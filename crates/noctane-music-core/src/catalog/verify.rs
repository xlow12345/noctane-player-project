//! Proves a stream URL really serves audio before Noctane offers it for playback.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use reqwest::{header, Client};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

const CHECK_TIMEOUT: Duration = Duration::from_secs(8);

/// `true` only if the URL answers a ranged request with 200/206 and an `audio/*`
/// content type. The body is never downloaded (the response is dropped).
pub async fn check_audio_url(client: &Client, url: &str, headers: &[(String, String)]) -> bool {
    let mut request = client.get(url).header(header::RANGE, "bytes=0-1");
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let response = request.timeout(CHECK_TIMEOUT).send().await;
    match response {
        Ok(r) => {
            let status = r.status().as_u16();
            let audio = r
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(|t| t.trim().to_ascii_lowercase().starts_with("audio/"))
                .unwrap_or(false);
            (status == 200 || status == 206) && audio
        }
        Err(_) => false,
    }
}

/// Checks many `(key, url)` pairs concurrently (at most `limit` at a time).
pub async fn check_many(
    client: &Client,
    items: Vec<(String, String)>,
    limit: usize,
) -> HashMap<String, bool> {
    let permits = Arc::new(Semaphore::new(limit.max(1)));
    let mut tasks = JoinSet::new();
    for (key, url) in items {
        let (client, permits) = (client.clone(), permits.clone());
        tasks.spawn(async move {
            let _permit = permits.acquire_owned().await;
            (key, check_audio_url(&client, &url, &[]).await)
        });
    }
    let mut results = HashMap::new();
    while let Some(done) = tasks.join_next().await {
        if let Ok((key, ok)) = done {
            results.insert(key, ok);
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Serves one canned response per connection on a local port.
    async fn serve(response: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf).await;
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        format!("http://{addr}/stream")
    }

    #[tokio::test]
    async fn accepts_audio_and_rejects_everything_else() {
        let client = Client::new();
        let audio = serve("HTTP/1.1 206 Partial Content\r\nContent-Type: audio/mpeg\r\nContent-Length: 2\r\n\r\nab").await;
        let html =
            serve("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\n\r\nab")
                .await;
        let missing = serve(
            "HTTP/1.1 404 Not Found\r\nContent-Type: audio/mpeg\r\nContent-Length: 0\r\n\r\n",
        )
        .await;
        assert!(check_audio_url(&client, &audio, &[]).await);
        assert!(
            !check_audio_url(&client, &html, &[]).await,
            "a web page is not a stream"
        );
        assert!(
            !check_audio_url(&client, &missing, &[]).await,
            "an error status is not a stream"
        );
        assert!(
            !check_audio_url(&client, "http://127.0.0.1:9/nothing", &[]).await,
            "unreachable is not a stream"
        );
    }

    #[tokio::test]
    async fn check_many_reports_each_key() {
        let client = Client::new();
        let ok = serve("HTTP/1.1 200 OK\r\nContent-Type: audio/ogg\r\nContent-Length: 2\r\n\r\nab")
            .await;
        let bad = serve("HTTP/1.1 500 Oops\r\nContent-Length: 0\r\n\r\n").await;
        let results = check_many(&client, vec![("good".into(), ok), ("bad".into(), bad)], 2).await;
        assert_eq!(results.get("good"), Some(&true));
        assert_eq!(results.get("bad"), Some(&false));
    }
}
