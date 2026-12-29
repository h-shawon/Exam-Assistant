//! A fake provider on this computer, so the tests need no key and cost nothing.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::*;

/// Answers one request and returns its address and, later, the request.
async fn fake(status: &str, body: &str) -> (String, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n{body}",
        body.len()
    );
    let request = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut buffer = [0; 1024];
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
            let read = stream.read(&mut buffer).await.unwrap();
            assert!(read > 0, "the request ended early");
            request.extend_from_slice(&buffer[..read]);
        }
        stream.write_all(response.as_bytes()).await.unwrap();
        String::from_utf8(request).unwrap().to_lowercase()
    });
    (address, request)
}

#[tokio::test]
async fn lists_openai_compatible_models_with_the_key() {
    let body = r#"{"object":"list","data":[{"id":"b"},{"id":"a"},{"id":"b"}]}"#;
    let (address, request) = fake("200 OK", body).await;
    let models = list_models(Provider::Custom, &address, Some("k1")).await;
    assert_eq!(models.unwrap(), ["a", "b"]);
    let request = request.await.unwrap();
    assert!(request.starts_with("get /models "));
    assert!(request.contains("authorization: bearer k1"));
}

#[tokio::test]
async fn sends_no_authorization_without_a_key() {
    let (address, request) = fake("200 OK", r#"{"data":[]}"#).await;
    let models = list_models(Provider::Custom, &address, None).await;
    assert!(models.unwrap().is_empty());
    assert!(!request.await.unwrap().contains("authorization"));
}

#[tokio::test]
async fn drops_the_prefix_from_gemini_names() {
    let (address, _) = fake("200 OK", r#"{"data":[{"id":"models/x"}]}"#).await;
    let models = list_models(Provider::Gemini, &address, Some("k")).await;
    assert_eq!(models.unwrap(), ["x"]);
}

#[tokio::test]
async fn lists_claude_models_through_the_sdk() {
    let body = r#"{"data":[{"type":"model","id":"m1","display_name":"M",
        "created_at":"2026-01-01T00:00:00Z"}],"has_more":false,"first_id":"m1","last_id":"m1"}"#;
    let (address, request) = fake("200 OK", body).await;
    let models = list_models(Provider::Claude, &address, Some("k2")).await;
    assert_eq!(models.unwrap(), ["m1"]);
    let request = request.await.unwrap();
    assert!(request.starts_with("get /v1/models"));
    assert!(request.contains("authorization: bearer k2"), "{request}");
}

#[tokio::test]
async fn explains_errors_in_every_shape_without_the_key() {
    let bodies = [
        r#"{"error":{"message":"bad key secret-1"}}"#,
        r#"[{"error":{"message":"bad key secret-1"}}]"#,
        r#"{"error":"bad key secret-1"}"#,
    ];
    for body in bodies {
        let (address, _) = fake("401 Unauthorized", body).await;
        let error = list_models(Provider::Custom, &address, Some("secret-1")).await;
        assert_eq!(error.unwrap_err(), "The key was rejected. bad key ***");
    }

    let body = r#"{"type":"error","error":{"type":"authentication_error","message":"no secret-1"}}"#;
    let (address, _) = fake("401 Unauthorized", body).await;
    let error = list_models(Provider::Claude, &address, Some("secret-1")).await;
    assert_eq!(error.unwrap_err(), "The key was rejected. no ***");
}

#[tokio::test]
async fn does_not_follow_a_redirect() {
    for provider in [Provider::Custom, Provider::Claude] {
        let (address, _) = fake("302 Found\r\nlocation: http://127.0.0.1:1/", "").await;
        let error = list_models(provider, &address, Some("k")).await.unwrap_err();
        assert!(error.contains("redirect"), "{error}");
    }
}

#[tokio::test]
async fn says_when_the_provider_cannot_be_reached() {
    // Nothing listens on port 1.
    let error = list_models(Provider::Custom, "http://127.0.0.1:1", None).await;
    assert_eq!(error.unwrap_err(), UNREACHABLE);
}
