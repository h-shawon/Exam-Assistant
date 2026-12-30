//! WebSocket server that the browser extension connects to.
//!
//! It listens on the loopback address only. Any program or web page on this
//! computer can reach that address, so a client must pass two checks: the
//! browser-set `Origin` header has to belong to an extension, and the first
//! message has to carry the pairing code.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::time::Instant;
use tokio_tungstenite::accept_hdr_async_with_config;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::assistant::Source;
use crate::llm::media_type;

/// Must match `PORT` in `extension/src/connection.ts`.
pub const PORT: u16 = 17893;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// The extension pings every 20 seconds, so a longer silence means it is gone.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the user has to allow a capture, and the browser then has to send it.
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);
/// Enough for a page's text and for a resized screenshot in base64.
const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;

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
    Capture { id: u32 },
    AskCapture { id: u32 },
    Ocr { id: u32, image: String },
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum ServerMessage {
    Welcome,
    WrongCode,
    Pong,
    Received { id: u32 },
    Allowed { id: u32 },
    CaptureFailed { id: u32, message: String },
    ImageFailed { id: u32, message: String },
}

impl From<ServerMessage> for Message {
    fn from(message: ServerMessage) -> Self {
        let json = serde_json::to_string(&message).expect("server messages always serialize");
        Message::text(json)
    }
}

type OnChange = dyn Fn(&BridgeState) + Send + Sync;

/// What the bridge asks the app to do.
pub trait Desktop: Send + Sync + 'static {
    fn page(&self, page: Page);
    /// Asks the user. The receiver gets their decision.
    fn ask_capture(&self, source: Source) -> Result<(u64, oneshot::Receiver<bool>), String>;
    /// The client no longer waits for that decision.
    fn withdraw(&self, ask: u64);
    /// Captures the screen and shows the picture. Blocks until it is done.
    fn capture(&self);
    /// Shows a picture that the browser captured.
    fn picture(&self, image: Vec<u8>);
}

/// Shared state of the bridge. Every update is passed to `on_change`.
#[derive(Clone)]
pub struct Bridge {
    state: Arc<Mutex<BridgeState>>,
    on_change: Arc<OnChange>,
    desktop: Arc<dyn Desktop>,
}

/// A capture request that the user has not decided yet.
struct Waiting {
    ask: u64,
    id: u32,
    source: Source,
    decided: oneshot::Receiver<bool>,
    deadline: Instant,
    desktop: Arc<dyn Desktop>,
}

/// Takes the question off the screen if the client leaves or stops waiting.
impl Drop for Waiting {
    fn drop(&mut self) {
        self.desktop.withdraw(self.ask);
    }
}

/// What one paired client may still do.
#[derive(Default)]
struct Session {
    waiting: Option<Waiting>,
    /// Set when the user allows a browser capture. One picture may use it.
    allowed_until: Option<Instant>,
}

impl Session {
    async fn decision(&mut self) -> bool {
        match &mut self.waiting {
            Some(waiting) => {
                let decided = tokio::time::timeout_at(waiting.deadline, &mut waiting.decided);
                matches!(decided.await, Ok(Ok(true)))
            }
            None => std::future::pending().await,
        }
    }
}

impl Bridge {
    pub fn new(
        pairing_code: String,
        on_change: impl Fn(&BridgeState) + Send + Sync + 'static,
        desktop: impl Desktop,
    ) -> Self {
        let state = BridgeState {
            pairing_code,
            ..Default::default()
        };
        Self {
            state: Arc::new(Mutex::new(state)),
            on_change: Arc::new(on_change),
            desktop: Arc::new(desktop),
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
        let mut session = Session::default();
        let mut idle = Instant::now() + IDLE_TIMEOUT;
        loop {
            let reply = tokio::select! {
                message = tokio::time::timeout_at(idle, socket.next()) => {
                    let Ok(Some(Ok(message))) = message else {
                        break;
                    };
                    idle = Instant::now() + IDLE_TIMEOUT;
                    let Message::Text(text) = message else {
                        continue;
                    };
                    let Ok(message) = serde_json::from_str(&text) else {
                        break;
                    };
                    match self.reply(message, &mut session) {
                        Ok(reply) => reply,
                        Err(Refused) => break,
                    }
                }
                allowed = session.decision() => self.decided(allowed, &mut session),
            };
            let Some(reply) = reply else {
                continue;
            };
            if socket.send(reply.into()).await.is_err() {
                break;
            }
        }
    }

    /// The answer to one message, if it gets one now. Nothing here waits.
    fn reply(
        &self,
        message: ClientMessage,
        session: &mut Session,
    ) -> Result<Option<ServerMessage>, Refused> {
        Ok(Some(match message {
            ClientMessage::Page { id, page } => {
                self.desktop.page(page);
                ServerMessage::Received { id }
            }
            ClientMessage::Ping => ServerMessage::Pong,
            // Answered at once. The capture happens if the user allows it.
            ClientMessage::Capture { id } => match self.ask(id, Source::Desktop, session) {
                Ok(()) => ServerMessage::Received { id },
                Err(message) => ServerMessage::CaptureFailed { id, message },
            },
            // Answered when the user decides.
            ClientMessage::AskCapture { id } => match self.ask(id, Source::Browser, session) {
                Ok(()) => return Ok(None),
                Err(message) => ServerMessage::CaptureFailed { id, message },
            },
            ClientMessage::Ocr { id, image } => {
                let allowed = session.allowed_until.take();
                match STANDARD.decode(image) {
                    _ if allowed.is_none_or(|until| until < Instant::now()) => {
                        ServerMessage::ImageFailed {
                            id,
                            message: "Allow the capture in the desktop window first.".into(),
                        }
                    }
                    Ok(image) if media_type(&image).is_some() => {
                        self.desktop.picture(image);
                        ServerMessage::Received { id }
                    }
                    _ => ServerMessage::ImageFailed {
                        id,
                        message: "Can't read the screenshot.".into(),
                    },
                }
            }
            ClientMessage::Hello { .. } => return Err(Refused),
        }))
    }

    fn ask(&self, id: u32, source: Source, session: &mut Session) -> Result<(), String> {
        let (ask, decided) = self.desktop.ask_capture(source)?;
        session.waiting = Some(Waiting {
            ask,
            id,
            source,
            decided,
            deadline: Instant::now() + APPROVAL_TIMEOUT,
            desktop: self.desktop.clone(),
        });
        Ok(())
    }

    /// Acts on the user's decision, or on the lack of one in time.
    fn decided(&self, allowed: bool, session: &mut Session) -> Option<ServerMessage> {
        let waiting = session.waiting.take()?;
        match (waiting.source, allowed) {
            (Source::Desktop, true) => {
                let desktop = self.desktop.clone();
                tokio::task::spawn_blocking(move || desktop.capture());
                None
            }
            // The extension was already told that the request arrived.
            (Source::Desktop, false) => None,
            (Source::Browser, true) => {
                session.allowed_until = Some(Instant::now() + APPROVAL_TIMEOUT);
                Some(ServerMessage::Allowed { id: waiting.id })
            }
            (Source::Browser, false) => Some(ServerMessage::CaptureFailed {
                id: waiting.id,
                message: "The capture was not allowed in the desktop window.".into(),
            }),
        }
    }
}

/// A message that ends the connection.
struct Refused;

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
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    use crate::assistant::Assistant;
    use crate::llm::tests::target;
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

    const CODE: &str = "0123456789abcdef";
    const EXTENSION: &str = "chrome-extension://abcdefghijklmnop";

    type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;

    type Pages = Arc<Mutex<Vec<Page>>>;

    const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

    /// The app with a real assistant, a fake screen and a fake provider.
    #[derive(Clone)]
    struct Fake {
        assistant: Assistant,
        pages: Pages,
        captures: Arc<AtomicUsize>,
        provider: String,
    }

    impl Fake {
        fn new(provider: &str) -> Self {
            Self {
                assistant: Assistant::new(|_| {}),
                pages: Pages::default(),
                captures: Arc::default(),
                provider: provider.into(),
            }
        }
    }

    impl Desktop for Fake {
        fn page(&self, page: Page) {
            self.pages.lock().unwrap().push(page);
        }
        fn ask_capture(&self, source: Source) -> Result<(u64, oneshot::Receiver<bool>), String> {
            self.assistant.ask_capture(source)
        }
        fn withdraw(&self, ask: u64) {
            self.assistant.withdraw(ask);
        }
        fn capture(&self) {
            self.captures.fetch_add(1, SeqCst);
            self.assistant.offer(PNG.to_vec(), Ok(target(&self.provider)));
        }
        fn picture(&self, image: Vec<u8>) {
            self.assistant.offer(image, Ok(target(&self.provider)));
        }
    }

    async fn serve(fake: Fake) -> (Bridge, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let bridge = Bridge::new(CODE.into(), |_| {}, fake);
        tokio::spawn(bridge.clone().serve(listener));
        (bridge, port)
    }

    async fn start() -> (Bridge, u16, Pages) {
        let fake = Fake::new("http://127.0.0.1:1");
        let pages = fake.pages.clone();
        let (bridge, port) = serve(fake).await;
        (bridge, port, pages)
    }

    async fn paired(port: u16) -> Client {
        let mut client = connect(port, Some(EXTENSION)).await.unwrap();
        let hello = format!(r#"{{"type":"hello","code":"{CODE}"}}"#);
        exchange(&mut client, &hello).await;
        client
    }

    async fn eventually(check: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !check() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("it should happen");
    }

    async fn next(client: &mut Client) -> String {
        match tokio::time::timeout(Duration::from_secs(5), client.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => text.to_string(),
            other => panic!("expected a message, got {other:?}"),
        }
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

    /// The extension's desktop button, from the message to the provider.
    #[tokio::test]
    async fn captures_and_uploads_only_after_allow_and_send() {
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", provider.local_addr().unwrap());
        let fake = Fake::new(&address);
        let (assistant, captures) = (fake.assistant.clone(), fake.captures.clone());
        let (_, port) = serve(fake).await;
        let mut client = paired(port).await;

        let reply = exchange(&mut client, r#"{"type":"capture","id":3}"#).await;
        assert_eq!(reply.as_deref(), Some(r#"{"type":"received","id":3}"#));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(captures.load(SeqCst), 0, "captured before Allow");

        assistant.decide(assistant.state().ask.unwrap().id, true);
        eventually(|| assistant.state().picture.is_some()).await;
        assert_eq!(captures.load(SeqCst), 1);
        let uploaded = tokio::time::timeout(Duration::from_millis(300), provider.accept()).await;
        assert!(uploaded.is_err(), "uploaded before Send");

        assistant.send(assistant.state().picture.unwrap().id, || Ok(target(&address)));
        tokio::time::timeout(Duration::from_secs(5), provider.accept())
            .await
            .expect("Send should upload")
            .unwrap();
    }

    /// The browser capture: the app is asked before the screen is shared.
    #[tokio::test]
    async fn takes_a_browser_picture_only_after_allow_and_uploads_nothing() {
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fake = Fake::new(&format!("http://{}", provider.local_addr().unwrap()));
        let assistant = fake.assistant.clone();
        let (_, port) = serve(fake).await;
        let mut client = paired(port).await;
        let picture = format!(
            r#"{{"type":"ocr","id":4,"image":"{}"}}"#,
            STANDARD.encode(PNG)
        );
        let refused = r#"{"type":"image-failed","id":4,"#;

        let reply = exchange(&mut client, &picture).await.unwrap();
        assert!(reply.starts_with(refused), "{reply}");

        let ask = r#"{"type":"ask-capture","id":5}"#;
        client.send(Message::text(ask)).await.unwrap();
        eventually(|| assistant.state().ask.is_some()).await;
        // The connection keeps working while the user decides.
        let pong = exchange(&mut client, r#"{"type":"ping"}"#).await;
        assert_eq!(pong.as_deref(), Some(r#"{"type":"pong"}"#));
        assistant.decide(assistant.state().ask.unwrap().id, true);
        assert_eq!(next(&mut client).await, r#"{"type":"allowed","id":5}"#);

        let reply = exchange(&mut client, &picture).await;
        assert_eq!(reply.as_deref(), Some(r#"{"type":"received","id":4}"#));
        assert!(assistant.state().picture.is_some());
        let uploaded = tokio::time::timeout(Duration::from_millis(300), provider.accept()).await;
        assert!(uploaded.is_err(), "uploaded before Send");

        // One approval is for one picture.
        let reply = exchange(&mut client, &picture).await.unwrap();
        assert!(reply.starts_with(refused), "{reply}");
    }

    #[tokio::test]
    async fn refuses_a_denied_capture_and_forgets_a_client_that_leaves() {
        let fake = Fake::new("http://127.0.0.1:1");
        let assistant = fake.assistant.clone();
        let captures = fake.captures.clone();
        let (_, port) = serve(fake).await;
        let mut client = paired(port).await;

        let ask = r#"{"type":"ask-capture","id":5}"#;
        client.send(Message::text(ask)).await.unwrap();
        eventually(|| assistant.state().ask.is_some()).await;
        assistant.decide(assistant.state().ask.unwrap().id, false);
        let reply = next(&mut client).await;
        assert!(reply.starts_with(r#"{"type":"capture-failed","id":5,"#), "{reply}");

        exchange(&mut client, r#"{"type":"capture","id":6}"#).await;
        assert!(assistant.state().ask.is_some());
        drop(client);
        eventually(|| assistant.state().ask.is_none()).await;
        assert_eq!(captures.load(SeqCst), 0);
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
