//! Local stand-in for the OAuth token endpoint, used by refresh tests so they
//! never contact Anthropic.

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

/// A mock token endpoint that answers every request with one fixed response
/// and records each request body.
pub(crate) struct MockTokenEndpoint {
    pub(crate) url: String,
    request_bodies: Arc<Mutex<Vec<String>>>,
}

impl MockTokenEndpoint {
    pub(crate) async fn start(status: u16, body: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1/oauth/token", listener.local_addr().unwrap());
        let request_bodies = Arc::new(Mutex::new(Vec::new()));
        let recorded = request_bodies.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                respond(stream, status, body, &recorded).await;
            }
        });
        Self {
            url,
            request_bodies,
        }
    }

    pub(crate) fn request_bodies(&self) -> Vec<String> {
        self.request_bodies.lock().unwrap().clone()
    }
}

/// A mock token endpoint that retires a refresh token the moment it receives
/// it, as a rotating OAuth server does. `rt_a` is valid at first; its use
/// issues `at_1`/`rt_1`, whose use issues `at_2`/`rt_2`, and so on. Any other
/// token gets `400 invalid_grant`.
///
/// Every response waits until the test calls [`Self::release`], so a test
/// decides what happens while a refresh is in flight.
pub(crate) struct RotatingTokenEndpoint {
    pub(crate) url: String,
    refresh_tokens_received: Arc<Mutex<Vec<String>>>,
    gate: Arc<Semaphore>,
}

impl RotatingTokenEndpoint {
    pub(crate) async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1/oauth/token", listener.local_addr().unwrap());
        let received = Arc::new(Mutex::new(Vec::new()));
        let gate = Arc::new(Semaphore::new(0));
        let valid = Arc::new(Mutex::new(("rt_a".to_string(), 0)));
        let (recorded, response_gate) = (received.clone(), gate.clone());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (recorded, gate, valid) =
                    (recorded.clone(), response_gate.clone(), valid.clone());
                tokio::spawn(async move {
                    let body = read_request_body(&mut stream).await;
                    let sent = body
                        .split('&')
                        .find_map(|pair| pair.strip_prefix("refresh_token="))
                        .unwrap()
                        .to_string();
                    let (status, response) = {
                        let mut valid = valid.lock().unwrap();
                        if sent == valid.0 {
                            let n = valid.1 + 1;
                            *valid = (format!("rt_{n}"), n);
                            (
                                200,
                                format!(
                                    r#"{{"access_token":"at_{n}","refresh_token":"rt_{n}","expires_in":28800}}"#
                                ),
                            )
                        } else {
                            (400, r#"{"error":"invalid_grant"}"#.to_string())
                        }
                    };
                    recorded.lock().unwrap().push(sent);
                    let _open = gate.acquire().await.unwrap();
                    // The client may have hung up, which is what some tests do.
                    let _ = write_response(&mut stream, status, &response).await;
                });
            }
        });
        Self {
            url,
            refresh_tokens_received: received,
            gate,
        }
    }

    /// Let every held and future response through.
    pub(crate) fn release(&self) {
        self.gate.add_permits(1);
    }

    /// Every refresh token received so far, in order.
    pub(crate) fn refresh_tokens_received(&self) -> Vec<String> {
        self.refresh_tokens_received.lock().unwrap().clone()
    }

    /// Wait until this many refresh requests have arrived in total.
    pub(crate) async fn wait_for_requests(&self, count: usize) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while self.refresh_tokens_received().len() < count {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("the expected refresh request never arrived");
    }
}

/// HTTP client that bypasses any proxy configured in the environment, so
/// requests reach the loopback mock. The timeout turns a stalled mock into a
/// test failure instead of a hang.
pub(crate) fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap()
}

/// Read one HTTP/1.1 request, record its body, then write the fixed response.
/// Recording first guarantees the body is visible once the client has the
/// response.
async fn respond(mut stream: TcpStream, status: u16, body: &str, recorded: &Mutex<Vec<String>>) {
    let request_body = read_request_body(&mut stream).await;
    recorded.lock().unwrap().push(request_body);
    write_response(&mut stream, status, body).await.unwrap();
}

/// Read one HTTP/1.1 request and return its body.
async fn read_request_body(stream: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk).await.unwrap();
        assert!(n > 0, "connection closed before request headers completed");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let headers = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
    let content_length: usize = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .map(|v| v.trim().parse().unwrap())
        .unwrap_or(0);
    while buf.len() < header_end + content_length {
        let n = stream.read(&mut chunk).await.unwrap();
        assert!(n > 0, "connection closed before request body completed");
        buf.extend_from_slice(&chunk[..n]);
    }
    String::from_utf8_lossy(&buf[header_end..header_end + content_length]).into_owned()
}

/// Write a JSON response and close the connection.
async fn write_response(stream: &mut TcpStream, status: u16, body: &str) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status} Mock\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}
