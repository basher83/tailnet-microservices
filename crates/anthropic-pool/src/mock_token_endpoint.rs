//! Local stand-in for the OAuth token endpoint, used by refresh tests so they
//! never contact Anthropic.

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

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
    recorded
        .lock()
        .unwrap()
        .push(String::from_utf8_lossy(&buf[header_end..header_end + content_length]).into_owned());
    let response = format!(
        "HTTP/1.1 {status} Mock\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
}
