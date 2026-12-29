//! WebSocket server that the browser extension connects to.
//!
//! It listens on the loopback address only. Any program or web page on this
//! computer can reach that address, so a client must pass two checks: the
//! browser-set `Origin` header has to belong to an extension, and the first
//! message has to carry the pairing code.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::accept_hdr_async_with_config;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// Must match `PORT` in `extension/src/connection.ts`.
pub const PORT: u16 = 17893;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// The extension pings every 20 seconds, so a longer silence means it is gone.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub title: String,
    pub url: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeState {
    pub pairing_code: String,
    pub connections: usize,
    pub error: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum ClientMessage {
    Hello { code: String },
    Ping,
    Page { id: u32, page: Page },
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum ServerMessage {
    Welcome,
    WrongCode,
    Pong,
    Received { id: u32 },
}

impl From<ServerMessage> for Message {
    fn from(message: ServerMessage) -> Self {
        let json = serde_json::to_string(&message).expect("server messages always serialize");
        Message::text(json)
    }
}

type OnChange = dyn Fn(&BridgeState) + Send + Sync;
type OnPage = dyn Fn(Page) + Send + Sync;

/// Shared state of the bridge. Every update is passed to `on_change`.
#[derive(Clone)]
pub struct Bridge {
    state: Arc<Mutex<BridgeState>>,
    on_change: Arc<OnChange>,
    on_page: Arc<OnPage>,
}

impl Bridge {
    pub fn new(
        pairing_code: String,
        on_change: impl Fn(&BridgeState) + Send + Sync + 'static,
        on_page: impl Fn(Page) + Send + Sync + 'static,
    ) -> Self {
        let state = BridgeState {
            pairing_code,
            ..Default::default()
        };
        Self {
            state: Arc::new(Mutex::new(state)),
            on_change: Arc::new(on_change),
            on_page: Arc::new(on_page),
        }
    }

    pub fn state(&self) -> BridgeState {
        self.state.lock().unwrap().clone()
    }

    fn update(&self, change: impl FnOnce(&mut BridgeState)) {
        let mut state = self.state.lock().unwrap();
        change(&mut state);
        (self.on_change)(&state);
    }

    /// Shows why the bridge can't work.
    pub fn fail(&self, message: String) {
        self.update(|s| s.error = Some(message));
    }

    /// Listens on `PORT` until the app exits.
    pub async fn run(self) {
        match TcpListener::bind(("127.0.0.1", PORT)).await {
            Ok(listener) => self.serve(listener).await,
            Err(e) => self.fail(format!("Can't listen on port {PORT}: {e}")),
        }
    }

    async fn serve(self, listener: TcpListener) {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let bridge = self.clone();
                    tokio::spawn(async move { bridge.handle(stream).await });
                }
                // Usually too many open files. Waiting avoids a busy loop.
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }

    async fn handle(&self, stream: TcpStream) {
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE_BYTES))
            .max_frame_size(Some(MAX_MESSAGE_BYTES));
        let accept = accept_hdr_async_with_config(stream, check_origin, Some(config));
        let Ok(Ok(mut socket)) = tokio::time::timeout(HANDSHAKE_TIMEOUT, accept).await else {
            return;
        };

        let hello = tokio::time::timeout(HANDSHAKE_TIMEOUT, socket.next()).await;
        let Ok(Some(Ok(Message::Text(text)))) = hello else {
            return;
        };
        let Ok(ClientMessage::Hello { code }) = serde_json::from_str(&text) else {
            return;
        };
        if !same_code(&code, &self.state().pairing_code) {
            let _ = socket.send(ServerMessage::WrongCode.into()).await;
            let _ = socket.close(None).await;
            return;
        }
        if socket.send(ServerMessage::Welcome.into()).await.is_err() {
            return;
        }

        let _connection = Connection::open(self);
        while let Ok(Some(Ok(message))) = tokio::time::timeout(IDLE_TIMEOUT, socket.next()).await {
            let Message::Text(text) = message else {
                continue;
            };
            let reply = match serde_json::from_str(&text) {
                Ok(ClientMessage::Page { id, page }) => {
                    // Returns at once, so the connection stays responsive.
                    (self.on_page)(page);
                    ServerMessage::Received { id }
                }
                Ok(ClientMessage::Ping) => ServerMessage::Pong,
                Ok(ClientMessage::Hello { .. }) | Err(_) => break,
            };
            if socket.send(reply.into()).await.is_err() {
                break;
            }
        }
    }
}

/// Counts a paired client for as long as it is alive.
struct Connection<'a>(&'a Bridge);

impl<'a> Connection<'a> {
    fn open(bridge: &'a Bridge) -> Self {
        bridge.update(|s| s.connections += 1);
        Self(bridge)
    }
}

impl Drop for Connection<'_> {
    fn drop(&mut self) {
        self.0.update(|s| s.connections -= 1);
    }
}

// The signature is set by tungstenite's `Callback` trait.
#[allow(clippy::result_large_err)]
fn check_origin(request: &Request, response: Response) -> Result<Response, ErrorResponse> {
    let origin = request
        .headers()
        .get("origin")
        .and_then(|value| value.to_str().ok());
    if origin.is_some_and(|origin| origin.starts_with("chrome-extension://")) {
        return Ok(response);
    }
    let mut refusal = ErrorResponse::new(None);
    *refusal.status_mut() = StatusCode::FORBIDDEN;
    Err(refusal)
}

/// Compares without stopping at the first difference, so timing reveals nothing.
fn same_code(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |diff, (x, y)| diff | (x ^ y))
            == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

    const CODE: &str = "0123456789abcdef";
    const EXTENSION: &str = "chrome-extension://abcdefghijklmnop";

    type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;

    type Pages = Arc<Mutex<Vec<Page>>>;

    async fn start() -> (Bridge, u16, Pages) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let pages = Pages::default();
        let received = pages.clone();
        let on_page = move |page| received.lock().unwrap().push(page);
        let bridge = Bridge::new(CODE.into(), |_| {}, on_page);
        tokio::spawn(bridge.clone().serve(listener));
        (bridge, port, pages)
    }

    async fn connect(port: u16, origin: Option<&str>) -> Option<Client> {
        let mut request = format!("ws://127.0.0.1:{port}")
            .into_client_request()
            .unwrap();
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("origin", origin.parse().unwrap());
        }
        connect_async(request).await.ok().map(|(client, _)| client)
    }

    async fn exchange(client: &mut Client, message: &str) -> Option<String> {
        client.send(Message::text(message)).await.unwrap();
        match client.next().await {
            Some(Ok(Message::Text(text))) => Some(text.to_string()),
            _ => None,
        }
    }

    #[tokio::test]
    async fn refuses_web_pages_and_clients_without_an_origin() {
        let (_, port, _) = start().await;
        assert!(connect(port, Some("https://example.com")).await.is_none());
        assert!(connect(port, None).await.is_none());
    }

    #[tokio::test]
    async fn refuses_a_wrong_pairing_code() {
        let (bridge, port, _) = start().await;
        let mut client = connect(port, Some(EXTENSION)).await.unwrap();
        let reply = exchange(&mut client, r#"{"type":"hello","code":"wrong"}"#).await;
        assert_eq!(reply.as_deref(), Some(r#"{"type":"wrong-code"}"#));
        assert_eq!(bridge.state().connections, 0);
    }

    #[tokio::test]
    async fn ignores_a_page_sent_before_pairing() {
        let (_, port, pages) = start().await;
        let mut client = connect(port, Some(EXTENSION)).await.unwrap();
        let page = r#"{"type":"page","id":1,"page":{"title":"t","url":"u","text":"x"}}"#;
        assert_eq!(exchange(&mut client, page).await, None);
        assert!(pages.lock().unwrap().is_empty());
    }

    /// The extension allows 100,000 UTF-16 units. A control character is the
    /// longest of them in JSON, at six bytes.
    #[tokio::test]
    async fn accepts_the_longest_text_the_extension_sends() {
        let (_, port, pages) = start().await;
        let mut client = connect(port, Some(EXTENSION)).await.unwrap();
        let hello = format!(r#"{{"type":"hello","code":"{CODE}"}}"#);
        exchange(&mut client, &hello).await;

        let text = "\u{1}".repeat(100_000);
        let page = serde_json::json!({
            "type": "page",
            "id": 1,
            "page": { "title": "t", "url": "u", "text": text },
        });
        let reply = exchange(&mut client, &page.to_string()).await;
        assert_eq!(reply.as_deref(), Some(r#"{"type":"received","id":1}"#));
        assert_eq!(pages.lock().unwrap()[0].text, text);
    }

    #[tokio::test]
    async fn stores_a_page_from_a_paired_client_and_notices_when_it_leaves() {
        let (bridge, port, pages) = start().await;
        let mut client = connect(port, Some(EXTENSION)).await.unwrap();
        let hello = format!(r#"{{"type":"hello","code":"{CODE}"}}"#);
        let reply = exchange(&mut client, &hello).await;
        assert_eq!(reply.as_deref(), Some(r#"{"type":"welcome"}"#));

        let page = r#"{"type":"page","id":7,"page":{"title":"t","url":"u","text":"What is 2+2?\nPick one."}}"#;
        let reply = exchange(&mut client, page).await;
        assert_eq!(reply.as_deref(), Some(r#"{"type":"received","id":7}"#));
        assert_eq!(bridge.state().connections, 1);
        assert_eq!(pages.lock().unwrap()[0].text, "What is 2+2?\nPick one.");

        drop(client);
        tokio::time::timeout(Duration::from_secs(5), async {
            while bridge.state().connections > 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the connection should be dropped");
    }
}
