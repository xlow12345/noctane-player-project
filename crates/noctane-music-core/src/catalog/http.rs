use reqwest::Client;
use serde::de::DeserializeOwned;

use crate::error::{CatalogError, CatalogResult};

pub fn build_client(user_agent: &str) -> Client {
    Client::builder()
        .user_agent(user_agent)
        .connect_timeout(std::time::Duration::from_secs(8))
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .expect("HTTP client configuration is valid")
}

/// GETs JSON. Network failures, non-2xx statuses and errors delivered inside a 200
/// response all become descriptive errors. A server error or dropped connection is
/// retried once, since public APIs have occasional blips.
pub async fn get_json<T: DeserializeOwned>(
    client: &Client,
    url: &str,
    query: &[(&str, String)],
) -> CatalogResult<T> {
    let mut attempt = 0;
    let (status, body) = loop {
        attempt += 1;
        let outcome = async {
            let response = client
                .get(url)
                .query(query)
                .send()
                .await
                .map_err(|e| CatalogError::network(describe(&e)))?;
            let status = response.status();
            let body = response
                .text()
                .await
                .map_err(|e| CatalogError::network(describe(&e)))?;
            Ok::<_, CatalogError>((status, body))
        }
        .await;
        match outcome {
            Ok((status, _)) if status.is_server_error() && attempt < 2 => {}
            Err(_) if attempt < 2 => {}
            Ok(done) => break done,
            Err(e) => return Err(e),
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    };
    if !status.is_success() {
        return Err(CatalogError::provider(format!("{url} answered {status}")));
    }

    let value: serde_json::Value = serde_json::from_str(&body)
        .map_err(|e| CatalogError::provider(format!("{url} returned invalid JSON: {e}")))?;
    if let Some(error) = value.get("error") {
        let message = error
            .get("message")
            .and_then(|m| m.as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| error.to_string());
        return Err(CatalogError::provider(format!("{url}: {message}")));
    }
    serde_json::from_value(value)
        .map_err(|e| CatalogError::provider(format!("{url} returned unexpected data: {e}")))
}

fn describe(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "the request timed out".into()
    } else if e.is_connect() {
        "could not connect (are you offline?)".into()
    } else {
        e.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::CatalogErrorKind;
    use serde::Deserialize;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[derive(Debug, Deserialize, PartialEq, Eq)]
    struct Payload {
        value: u32,
    }

    async fn start_server(responses: Vec<Vec<u8>>) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        tokio::spawn(async move {
            for resp in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                hits_clone.fetch_add(1, Ordering::SeqCst);
                let _ = socket.write_all(&resp).await;
                let _ = socket.shutdown().await;
            }
        });
        (format!("http://{addr}/test"), hits)
    }

    fn http_response(status: &str, body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.as_bytes().len(),
            body
        )
        .into_bytes()
    }

    #[tokio::test]
    async fn success_deserializes_json() {
        let (url, hits) = start_server(vec![http_response("200 OK", r#"{"value":42}"#)]).await;
        let client = build_client("Test/1.0");
        let result: Payload = get_json(&client, &url, &[]).await.unwrap();
        assert_eq!(result, Payload { value: 42 });
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn http_4xx_no_retry_returns_provider_error() {
        let (url, hits) =
            start_server(vec![http_response("404 Not Found", r#"{"error":"nope"}"#)]).await;
        let client = build_client("Test/1.0");
        let err = get_json::<Payload>(&client, &url, &[]).await.unwrap_err();
        assert_eq!(err.kind, CatalogErrorKind::Provider);
        assert_eq!(err.message, format!("{url} answered 404 Not Found"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn http_5xx_retries_once_then_provider_error() {
        let (url, hits) = start_server(vec![
            http_response("500 Internal Server Error", r#"{}"#),
            http_response("500 Internal Server Error", r#"{}"#),
        ])
        .await;
        let client = build_client("Test/1.0");
        let err = get_json::<Payload>(&client, &url, &[]).await.unwrap_err();
        assert_eq!(err.kind, CatalogErrorKind::Provider);
        assert_eq!(
            err.message,
            format!("{url} answered 500 Internal Server Error")
        );
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn successful_response_with_error_field_uses_message() {
        let (url, hits) = start_server(vec![http_response(
            "200 OK",
            r#"{"error":{"message":"bad key"}}"#,
        )])
        .await;
        let client = build_client("Test/1.0");
        let err = get_json::<Payload>(&client, &url, &[]).await.unwrap_err();
        assert_eq!(err.kind, CatalogErrorKind::Provider);
        assert_eq!(err.message, format!("{url}: bad key"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn invalid_json_returns_provider_error() {
        let (url, hits) = start_server(vec![http_response("200 OK", "not json")]).await;
        let client = build_client("Test/1.0");
        let err = get_json::<Payload>(&client, &url, &[]).await.unwrap_err();
        assert_eq!(err.kind, CatalogErrorKind::Provider);
        assert!(err
            .message
            .starts_with(&format!("{url} returned invalid JSON: ")));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn unexpected_data_returns_provider_error() {
        let (url, hits) = start_server(vec![http_response("200 OK", r#"{"value":"oops"}"#)]).await;
        let client = build_client("Test/1.0");
        let err = get_json::<Payload>(&client, &url, &[]).await.unwrap_err();
        assert_eq!(err.kind, CatalogErrorKind::Provider);
        assert!(err
            .message
            .starts_with(&format!("{url} returned unexpected data: ")));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn transport_failure_retries_then_succeeds() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("http://{addr}/test");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        tokio::spawn(async move {
            // First attempt: accept and drop without response to trigger read/transport error.
            let (socket, _) = listener.accept().await.unwrap();
            hits_clone.fetch_add(1, Ordering::SeqCst);
            drop(socket);
            // Second attempt: respond successfully.
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            hits_clone.fetch_add(1, Ordering::SeqCst);
            let resp = http_response("200 OK", r#"{"value":7}"#);
            let _ = socket.write_all(&resp).await;
            let _ = socket.shutdown().await;
        });
        let client = build_client("Test/1.0");
        let result: Payload = get_json(&client, &url, &[]).await.unwrap();
        assert_eq!(result, Payload { value: 7 });
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }
}
