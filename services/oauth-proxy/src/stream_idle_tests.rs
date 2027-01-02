//! Integration tests for what the stream idle timeout counts as idle.

use super::*;
use crate::tests::test_app_state;
use axum::body::Body;
use bytes::Bytes;

/// The idle timeout is about the upstream. A client that stops reading for
/// longer than the timeout, over a healthy upstream, must still get every byte.
#[tokio::test]
async fn client_that_pauses_past_the_idle_timeout_gets_the_whole_stream() {
    const CHUNK: usize = 64 * 1024;
    // 32 MiB, more than the sockets buffer, so the proxy has to wait for the client.
    const CHUNKS: usize = 512;
    const IDLE_TIMEOUT: Duration = Duration::from_millis(500);

    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}", upstream.local_addr().unwrap());
    tokio::spawn(async move {
        let app = Router::new().fallback(|| async {
            Body::from_stream(futures_util::stream::iter(
                (0..CHUNKS).map(|_| Ok::<_, std::io::Error>(Bytes::from_static(&[b'x'; CHUNK]))),
            ))
        });
        axum::serve(upstream, app).await.unwrap();
    });

    let mut state = test_app_state(&upstream_url, vec![]);
    state.proxy.timeout = IDLE_TIMEOUT;
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(proxy, build_router(state, 1000)).await.unwrap();
    });

    let response = reqwest::get(format!("{proxy_url}/v1/messages"))
        .await
        .unwrap();
    tokio::time::sleep(IDLE_TIMEOUT * 3).await;
    let body = response.bytes().await.unwrap();

    assert_eq!(body.len(), CHUNK * CHUNKS);
}
