//! What the app is doing with the latest page.

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::Serialize;
use tokio::sync::oneshot;
use tokio::task::AbortHandle;

use crate::bridge::Page;
use crate::llm::{self, Answers, Target};
use crate::settings::Sent;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum Status {
    #[default]
    Waiting,
    Thinking {
        /// When the request started, in milliseconds since 1970.
        since: u64,
    },
    Answered(Answers),
    Failed {
        message: String,
    },
}

/// Where a picture goes if the user presses Send.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Destination {
    pub provider: &'static str,
    pub address: String,
    pub model: String,
}

impl Destination {
    fn of(target: &Target) -> Self {
        Self {
            provider: target.provider.name(),
            address: target.address.clone(),
            model: target.model.clone(),
        }
    }
}

/// A picture that is only in memory, as the window sees it.
#[derive(Debug, Clone, Serialize)]
pub struct Picture {
    pub id: u64,
    /// `None` if it can't be sent, and `problem` says why.
    pub to: Option<Destination>,
    pub problem: Option<String>,
    pub sending: bool,
}

/// Who wants the screen captured.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Desktop,
    Browser,
}

/// A capture that the extension asked for and the user has not yet allowed.
#[derive(Debug, Clone, Serialize)]
pub struct Ask {
    pub id: u64,
    pub source: Source,
}

/// Set when the page is text that was read from a picture.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Read {
    pub cut_off: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AssistantState {
    pub page: Option<Page>,
    #[serde(flatten)]
    pub status: Status,
    pub read: Option<Read>,
    pub picture: Option<Picture>,
    pub ask: Option<Ask>,
    /// Why a capture failed.
    pub notice: Option<String>,
}

type OnChange = dyn Fn(&AssistantState) + Send + Sync;

#[derive(Default)]
struct Inner {
    state: AssistantState,
    /// Goes up with each page, so that an old answer can be recognised.
    number: u64,
    request: Option<(AbortHandle, Sent)>,
    /// The bytes of `state.picture`. They are never written to disk.
    image: Option<Arc<Vec<u8>>>,
    /// Answers the client that waits for `state.ask`.
    decision: Option<oneshot::Sender<bool>>,
    last_id: u64,
}

impl Inner {
    fn drop_picture(&mut self) {
        self.state.picture = None;
        self.image = None;
    }

    fn sending(&self) -> bool {
        self.state.picture.as_ref().is_some_and(|p| p.sending)
    }

    /// Stops the request. A picture that was being uploaded goes back to
    /// waiting for Send.
    fn stop(&mut self, why: &str) {
        if let Some((old, _)) = self.request.take() {
            old.abort();
        }
        // The task may be past the point where aborting stops it.
        self.number += 1;
        if let Some(picture) = self.state.picture.as_mut().filter(|p| p.sending) {
            picture.sending = false;
            picture.problem = Some(why.into());
        }
    }
}

#[derive(Clone)]
pub struct Assistant {
    inner: Arc<Mutex<Inner>>,
    on_change: Arc<OnChange>,
}

impl Assistant {
    pub fn new(on_change: impl Fn(&AssistantState) + Send + Sync + 'static) -> Self {
        Self {
            inner: Arc::default(),
            on_change: Arc::new(on_change),
        }
    }

    pub fn state(&self) -> AssistantState {
        self.inner.lock().unwrap().state.clone()
    }

    /// Cancels the request for the previous page and starts one for this page.
    /// `target` says where to send it, or why it can't be sent. It is called
    /// under the lock, so that `review` sees every request. Must be called
    /// inside a Tokio runtime.
    pub fn ask(&self, page: Page, target: impl FnOnce() -> Result<Target, String>) {
        let mut inner = self.inner.lock().unwrap();
        self.start(&mut inner, page, None, target);
    }

    /// Holds a new picture for the user to look at. Nothing is uploaded.
    pub fn offer(&self, image: Vec<u8>, target: Result<Target, String>) {
        let mut inner = self.inner.lock().unwrap();
        // An upload of the previous picture ends here, with that picture.
        if inner.sending() {
            inner.stop("");
            inner.state.status = Status::Waiting;
            inner.state.page = None;
        }
        inner.last_id += 1;
        let (to, problem) = match target {
            Ok(target) => (Some(Destination::of(&target)), None),
            Err(message) => (None, Some(message)),
        };
        inner.state.picture = Some(Picture {
            id: inner.last_id,
            to,
            problem,
            sending: false,
        });
        inner.image = Some(Arc::new(image));
        inner.state.notice = None;
        (self.on_change)(&inner.state);
    }

    /// Shows the settings as they are now with a picture that waits for Send.
    pub fn retarget(&self, target: Result<Target, String>) {
        let mut inner = self.inner.lock().unwrap();
        let Some(picture) = inner.state.picture.as_mut().filter(|p| !p.sending) else {
            return;
        };
        (picture.to, picture.problem) = match target {
            Ok(target) => (Some(Destination::of(&target)), None),
            Err(message) => (None, Some(message)),
        };
        (self.on_change)(&inner.state);
    }

    /// The waiting picture as a `data:` URL, for the window to show.
    pub fn picture_url(&self, id: u64) -> Option<String> {
        let inner = self.inner.lock().unwrap();
        inner.state.picture.as_ref().filter(|p| p.id == id)?;
        let image = inner.image.as_ref()?;
        let media = llm::media_type(image)?;
        Some(format!("data:{media};base64,{}", STANDARD.encode(&**image)))
    }

    /// The user pressed Send: reads the picture and asks about its text. The
    /// upload goes only to the destination that the window showed. Must be
    /// called inside a Tokio runtime.
    pub fn send(&self, id: u64, target: impl FnOnce() -> Result<Target, String>) {
        let mut inner = self.inner.lock().unwrap();
        let Some(picture) = inner.state.picture.clone() else {
            return;
        };
        let Some(image) = inner.image.clone() else {
            return;
        };
        if picture.id != id || picture.sending {
            return;
        }
        let target = target();
        let to = target.as_ref().ok().map(Destination::of);
        let problem = match &target {
            Err(message) => Some(message.clone()),
            Ok(_) if to != picture.to => {
                Some("The provider changed. Check it, then press Send again.".into())
            }
            Ok(_) => None,
        };
        // Before the picture is marked as being sent, or this would unmark it.
        if problem.is_none() {
            inner.stop("");
        }
        inner.state.picture = Some(Picture {
            sending: problem.is_none(),
            to,
            problem: problem.clone(),
            ..picture
        });
        let (Ok(target), None) = (target, problem) else {
            (self.on_change)(&inner.state);
            return;
        };

        inner.state.status = Status::Thinking { since: now() };
        inner.state.page = Some(capture_page(String::new()));
        inner.state.read = None;
        let sent = Sent {
            provider: target.provider,
            address: target.address.clone(),
            with_key: target.key.is_some(),
        };
        let number = inner.number;
        let assistant = self.clone();
        let task = tokio::spawn(async move {
            let reading = llm::read_image(&target, &image).await;
            drop(image);
            match reading {
                Ok(reading) => {
                    if let Some(page) = assistant.was_read(number, reading) {
                        let result = llm::ask(&target, &page).await;
                        assistant.finish(number, result);
                    }
                }
                Err(message) => assistant.was_not_read(number, message),
            }
        });
        inner.request = Some((task.abort_handle(), sent));
        (self.on_change)(&inner.state);
    }

    /// The text is here, so the picture is dropped. Returns the page to ask
    /// about, unless the request was stopped meanwhile.
    fn was_read(&self, number: u64, reading: llm::Reading) -> Option<Page> {
        let mut inner = self.inner.lock().unwrap();
        if number != inner.number {
            return None;
        }
        inner.drop_picture();
        let page = capture_page(reading.text);
        inner.state.page = Some(page.clone());
        inner.state.read = Some(Read {
            cut_off: reading.cut_off,
        });
        (self.on_change)(&inner.state);
        Some(page)
    }

    /// The picture stays, so that the user can send it again or discard it.
    fn was_not_read(&self, number: u64, message: String) {
        let mut inner = self.inner.lock().unwrap();
        if number != inner.number {
            return;
        }
        inner.request = None;
        if let Some(picture) = inner.state.picture.as_mut() {
            picture.sending = false;
            picture.problem = Some(message);
        }
        inner.state.status = Status::Waiting;
        inner.state.page = None;
        (self.on_change)(&inner.state);
    }

    /// Drops the picture, and stops its upload if that has started.
    pub fn discard(&self, id: u64) {
        let mut inner = self.inner.lock().unwrap();
        if inner.state.picture.as_ref().is_none_or(|p| p.id != id) {
            return;
        }
        if inner.sending() {
            inner.stop("");
            inner.state.status = Status::Waiting;
            inner.state.page = None;
        }
        inner.drop_picture();
        (self.on_change)(&inner.state);
    }

    /// Puts a request from the extension in front of the user. The receiver
    /// gets their decision. Only one can wait at a time.
    pub fn ask_capture(&self, source: Source) -> Result<(u64, oneshot::Receiver<bool>), String> {
        let mut inner = self.inner.lock().unwrap();
        if inner.state.ask.is_some() {
            return Err("Another capture is waiting in the desktop window.".into());
        }
        inner.last_id += 1;
        let id = inner.last_id;
        let (decision, decided) = oneshot::channel();
        inner.decision = Some(decision);
        inner.state.ask = Some(Ask { id, source });
        inner.state.notice = None;
        (self.on_change)(&inner.state);
        Ok((id, decided))
    }

    /// The user pressed Allow or Deny.
    pub fn decide(&self, id: u64, allowed: bool) {
        let mut inner = self.inner.lock().unwrap();
        if inner.state.ask.as_ref().is_none_or(|ask| ask.id != id) {
            return;
        }
        inner.state.ask = None;
        if let Some(decision) = inner.decision.take() {
            let _ = decision.send(allowed);
        }
        (self.on_change)(&inner.state);
    }

    /// Removes a request that nobody waits for any more.
    pub fn withdraw(&self, id: u64) {
        self.decide(id, false);
    }

    pub fn capture_failed(&self, message: String) {
        let mut inner = self.inner.lock().unwrap();
        inner.state.notice = Some(message);
        (self.on_change)(&inner.state);
    }

    /// Asks about the same page again, if the last request failed. For a
    /// capture this is the text that was read, so no picture is uploaded.
    /// Must be called inside a Tokio runtime.
    pub fn retry(&self, target: impl FnOnce() -> Result<Target, String>) {
        let mut inner = self.inner.lock().unwrap();
        // Checked under the lock, so that a page that just arrived is not replaced.
        if !matches!(inner.state.status, Status::Failed { .. }) {
            return;
        }
        let Some(page) = inner.state.page.clone().filter(|p| !p.text.is_empty()) else {
            return;
        };
        let read = inner.state.read.clone();
        self.start(&mut inner, page, read, target);
    }

    fn start(
        &self,
        inner: &mut Inner,
        page: Page,
        read: Option<Read>,
        target: impl FnOnce() -> Result<Target, String>,
    ) {
        inner.stop("Stopped because a new page arrived.");
        inner.state.page = Some(page.clone());
        inner.state.status = Status::Thinking { since: now() };
        inner.state.read = read;
        match target() {
            Ok(target) => {
                let sent = Sent {
                    provider: target.provider,
                    address: target.address.clone(),
                    with_key: target.key.is_some(),
                };
                let number = inner.number;
                let assistant = self.clone();
                let task = tokio::spawn(async move {
                    let result = llm::ask(&target, &page).await;
                    assistant.finish(number, result);
                });
                inner.request = Some((task.abort_handle(), sent));
            }
            Err(message) => inner.state.status = Status::Failed { message },
        }
        (self.on_change)(&inner.state);
    }

    /// Stops the request that is running, if there is one, and drops a picture
    /// that it was uploading.
    pub fn cancel(&self) {
        let mut inner = self.inner.lock().unwrap();
        if inner.request.is_none() {
            return;
        }
        if inner.sending() {
            inner.drop_picture();
        }
        self.fail_request(&mut inner, "You cancelled the request.");
    }

    /// Stops the running request if `reason` gives one for it.
    pub fn review(&self, reason: impl FnOnce(&Sent) -> Option<&'static str>) {
        let mut inner = self.inner.lock().unwrap();
        let Some(message) = inner.request.as_ref().and_then(|(_, sent)| reason(sent)) else {
            return;
        };
        self.fail_request(&mut inner, message);
    }

    fn fail_request(&self, inner: &mut Inner, message: &str) {
        inner.stop(message);
        inner.state.status = Status::Failed {
            message: message.into(),
        };
        (self.on_change)(&inner.state);
    }

    fn finish(&self, number: u64, result: Result<Answers, String>) {
        let mut inner = self.inner.lock().unwrap();
        // Aborting can't stop a task that is already past its last wait.
        if number != inner.number {
            return;
        }
        inner.request = None;
        inner.state.status = match result {
            Ok(answers) => Status::Answered(answers),
            Err(message) => Status::Failed { message },
        };
        (self.on_change)(&inner.state);
    }
}

/// The page made from a picture.
fn capture_page(text: String) -> Page {
    Page {
        title: "Screen capture".into(),
        url: String::new(),
        text,
    }
}

fn now() -> u64 {
    let since_1970 = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    since_1970.as_millis() as u64
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::net::TcpListener;

    use super::*;
    use crate::llm::tests::{body_of, fake, fake_series, page, reply, target};

    async fn settled(assistant: &Assistant) -> AssistantState {
        tokio::time::timeout(Duration::from_secs(5), async {
            while matches!(assistant.state().status, Status::Thinking { .. }) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the request should finish");
        assistant.state()
    }

    const PNG: [u8; 4] = [0x89, b'P', b'N', b'G'];

    /// A provider that counts how often anything connects to it.
    async fn untouched() -> (TcpListener, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        (listener, address)
    }

    async fn nothing_connects(listener: &TcpListener) {
        let connection = tokio::time::timeout(Duration::from_millis(300), listener.accept()).await;
        assert!(connection.is_err(), "something was uploaded");
    }

    fn picture(assistant: &Assistant) -> Picture {
        assistant.state().picture.expect("a picture should be waiting")
    }

    async fn gone(assistant: &Assistant) -> AssistantState {
        tokio::time::timeout(Duration::from_secs(5), async {
            while assistant.state().picture.is_some() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the picture should be dropped");
        settled(assistant).await
    }

    #[tokio::test]
    async fn uploads_nothing_before_send() {
        let (listener, address) = untouched().await;
        let assistant = Assistant::new(|_| {});

        assistant.offer(PNG.to_vec(), Ok(target(&address)));
        assistant.retarget(Ok(target(&address)));
        assistant.retry(|| Ok(target(&address)));
        assistant.cancel();

        let waiting = picture(&assistant);
        assert_eq!(waiting.to.unwrap().address, address);
        assert!(!waiting.sending);
        let url = assistant.picture_url(waiting.id).unwrap();
        assert!(url.starts_with("data:image/png;base64,"), "{url}");
        nothing_connects(&listener).await;
        assert_eq!(assistant.state().status, Status::Waiting);
    }

    #[tokio::test]
    async fn send_uploads_the_picture_answers_and_drops_it() {
        let ocr = reply("What is 2+2?\nA) 3 B) 4", "stop");
        let answers = reply(
            r#"{"questions":[{"question":"2+2?","answer":"4","explanation":"Sum."}]}"#,
            "stop",
        );
        let (address, requests) = fake_series(vec![ocr, answers]).await;
        let assistant = Assistant::new(|_| {});
        assistant.offer(PNG.to_vec(), Ok(target(&address)));
        let id = picture(&assistant).id;

        assistant.send(id, || Ok(target(&address)));
        // A second click does nothing.
        assistant.send(id, || Ok(target(&address)));
        let state = gone(&assistant).await;

        assert!(assistant.picture_url(id).is_none());
        assert!(matches!(state.status, Status::Answered(_)));
        assert_eq!(state.page.unwrap().text, "What is 2+2?\nA) 3 B) 4");
        assert!(!state.read.unwrap().cut_off);
        let requests = requests.await.unwrap();
        assert_eq!(requests.len(), 2);
        assert!(body_of(&requests[0])["messages"][0]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
        let answer = body_of(&requests[1]);
        let sent = answer["messages"][1]["content"].as_str().unwrap();
        assert!(sent.contains("What is 2+2?"), "{sent}");
    }

    #[tokio::test]
    async fn says_when_the_text_was_cut_off() {
        let (address, _) = fake_series(vec![
            reply("What is 2+", "length"),
            reply(r#"{"questions":[]}"#, "stop"),
        ])
        .await;
        let assistant = Assistant::new(|_| {});
        assistant.offer(PNG.to_vec(), Ok(target(&address)));
        assistant.send(picture(&assistant).id, || Ok(target(&address)));
        let state = gone(&assistant).await;
        assert!(state.read.unwrap().cut_off);
        assert_eq!(state.page.unwrap().text, "What is 2+");
    }

    #[tokio::test]
    async fn keeps_the_picture_for_another_send_if_it_cannot_be_read() {
        let (address, requests) = fake_series(vec![
            reply("", "stop"),
            reply("What is 4+4?", "stop"),
            reply(r#"{"questions":[]}"#, "stop"),
        ])
        .await;
        let assistant = Assistant::new(|_| {});
        assistant.offer(PNG.to_vec(), Ok(target(&address)));
        let id = picture(&assistant).id;

        assistant.send(id, || Ok(target(&address)));
        tokio::time::timeout(Duration::from_secs(5), async {
            while picture(&assistant).sending {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert!(picture(&assistant).problem.unwrap().contains("no text"));
        assert_eq!(assistant.state().status, Status::Waiting);
        // Retry is for text, so it uploads nothing.
        assistant.retry(|| Ok(target(&address)));
        assert!(!picture(&assistant).sending);

        assistant.send(id, || Ok(target(&address)));
        gone(&assistant).await;
        assert_eq!(requests.await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn retry_after_a_failed_answer_sends_only_the_text() {
        let (address, requests) = fake_series(vec![
            reply("What is 4+4?", "stop"),
            "not json".into(),
            reply(r#"{"questions":[]}"#, "stop"),
        ])
        .await;
        let assistant = Assistant::new(|_| {});
        assistant.offer(PNG.to_vec(), Ok(target(&address)));
        assistant.send(picture(&assistant).id, || Ok(target(&address)));
        let state = gone(&assistant).await;
        assert!(matches!(state.status, Status::Failed { .. }));

        assistant.retry(|| Ok(target(&address)));
        let state = settled(&assistant).await;
        assert!(matches!(state.status, Status::Answered(_)));
        assert!(state.read.is_some());
        let requests = requests.await.unwrap();
        assert!(!requests[2].contains("image_url"));
    }

    #[tokio::test]
    async fn does_not_send_to_a_provider_that_the_window_did_not_show() {
        let (listener, address) = untouched().await;
        let assistant = Assistant::new(|_| {});
        assistant.offer(PNG.to_vec(), Ok(target("http://127.0.0.1:1")));
        let id = picture(&assistant).id;

        assistant.send(id, || Ok(target(&address)));
        assistant.send(id + 1, || Ok(target(&address)));

        let waiting = picture(&assistant);
        assert!(!waiting.sending);
        assert!(waiting.problem.unwrap().contains("provider changed"));
        nothing_connects(&listener).await;
    }

    #[tokio::test]
    async fn discard_and_cancel_drop_the_picture() {
        let (listener, address) = untouched().await;
        let assistant = Assistant::new(|_| {});
        assistant.offer(PNG.to_vec(), Ok(target(&address)));
        let id = picture(&assistant).id;
        assistant.discard(id);
        assert!(assistant.state().picture.is_none());
        assistant.send(id, || Ok(target(&address)));
        nothing_connects(&listener).await;

        assistant.offer(PNG.to_vec(), Ok(target(&address)));
        let id = picture(&assistant).id;
        assistant.send(id, || Ok(target(&address)));
        let (mut stream, _) = listener.accept().await.unwrap();
        assistant.cancel();
        assert!(assistant.state().picture.is_none());
        assert!(assistant.picture_url(id).is_none());
        let mut sink = tokio::io::sink();
        tokio::time::timeout(Duration::from_secs(5), tokio::io::copy(&mut stream, &mut sink))
            .await
            .expect("the upload should be closed")
            .unwrap();
    }

    #[tokio::test]
    async fn one_capture_waits_for_approval_at_a_time() {
        let assistant = Assistant::new(|_| {});
        let (id, decided) = assistant.ask_capture(Source::Desktop).unwrap();
        assert!(assistant.ask_capture(Source::Browser).is_err());
        assistant.decide(id, true);
        assert_eq!(decided.await, Ok(true));
        let (id, decided) = assistant.ask_capture(Source::Browser).unwrap();
        assistant.withdraw(id);
        assert_eq!(decided.await, Ok(false));
        assert!(assistant.state().ask.is_none());
    }

    #[tokio::test]
    async fn reports_thinking_and_then_the_answer() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let assistant = Assistant::new(move |s| log.lock().unwrap().push(s.status.clone()));
        let (address, _) = fake("200 OK", &reply(r#"{"questions":[]}"#, "stop")).await;

        assistant.ask(page("p"), || Ok(target(&address)));
        let state = settled(&assistant).await;

        let answered = Status::Answered(Answers { questions: vec![] });
        assert_eq!(state.status, answered);
        let seen = seen.lock().unwrap();
        assert!(matches!(seen[0], Status::Thinking { since } if since > 0));
        assert_eq!(seen[1..], [answered]);
        let json = serde_json::to_value(&state).unwrap();
        assert_eq!(json["status"], "answered");
        assert!(json["questions"].is_array());
    }

    #[tokio::test]
    async fn says_why_a_page_cannot_be_sent() {
        let assistant = Assistant::new(|_| {});
        assistant.ask(page("p"), || Err("No model is chosen.".into()));
        let message = "No model is chosen.".into();
        assert_eq!(assistant.state().status, Status::Failed { message });
    }

    #[tokio::test]
    async fn cancels_the_old_request_when_a_new_page_arrives() {
        // Accepts the connection by itself but never answers.
        let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let slow = format!("http://{}", silent.local_addr().unwrap());
        let assistant = Assistant::new(|_| {});
        assistant.ask(page("old"), || Ok(target(&slow)));
        let (mut stream, _) = silent.accept().await.unwrap();

        let (fast, _) = fake("200 OK", &reply(r#"{"questions":[]}"#, "stop")).await;
        assistant.ask(page("new"), || Ok(target(&fast)));
        let state = settled(&assistant).await;
        assert_eq!(state.page.unwrap().title, "new");
        assert!(matches!(state.status, Status::Answered(_)));

        // The aborted task drops its connection, so the old server sees it end.
        let mut sink = tokio::io::sink();
        let closed = tokio::io::copy(&mut stream, &mut sink);
        tokio::time::timeout(Duration::from_secs(5), closed)
            .await
            .expect("the old request should be cancelled")
            .unwrap();
    }

    #[tokio::test]
    async fn cancel_stops_the_request_and_its_answer() {
        let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let slow = format!("http://{}", silent.local_addr().unwrap());
        let assistant = Assistant::new(|_| {});
        assistant.ask(page("p"), || Ok(target(&slow)));
        let (mut stream, _) = silent.accept().await.unwrap();

        assistant.cancel();
        let message = "You cancelled the request.".to_owned();
        let cancelled = Status::Failed { message };
        assert_eq!(assistant.state().status, cancelled);
        let mut sink = tokio::io::sink();
        let closed = tokio::io::copy(&mut stream, &mut sink);
        tokio::time::timeout(Duration::from_secs(5), closed)
            .await
            .expect("the connection should be closed")
            .unwrap();

        assistant.finish(1, Ok(Answers { questions: vec![] }));
        assert_eq!(assistant.state().status, cancelled);
    }

    #[tokio::test]
    async fn cancel_does_nothing_without_a_request() {
        let assistant = Assistant::new(|_| {});
        assistant.cancel();
        assert_eq!(assistant.state().status, Status::Waiting);
    }

    #[tokio::test]
    async fn retries_the_same_page_only_after_a_failure() {
        let assistant = Assistant::new(|_| {});
        assistant.retry(|| Err("nothing to retry".into()));
        assert_eq!(assistant.state().status, Status::Waiting);

        assistant.ask(page("p"), || Err("No model is chosen.".into()));
        let (address, _) = fake("200 OK", &reply(r#"{"questions":[]}"#, "stop")).await;
        assistant.retry(|| Ok(target(&address)));
        let state = settled(&assistant).await;
        assert!(matches!(state.status, Status::Answered(_)));
        assert_eq!(state.page.unwrap().title, "p");

        // A second click arrives after the answer.
        assistant.retry(|| Err("too late".into()));
        assert!(matches!(assistant.state().status, Status::Answered(_)));
    }

    #[tokio::test]
    async fn stops_the_request_when_there_is_a_reason() {
        let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let slow = format!("http://{}", silent.local_addr().unwrap());
        let assistant = Assistant::new(|_| {});
        assistant.ask(page("p"), || Ok(target(&slow)));
        let (mut stream, _) = silent.accept().await.unwrap();

        assistant.review(|_| None);
        assert!(matches!(assistant.state().status, Status::Thinking { .. }));
        assistant.review(|sent| {
            assert_eq!(sent.address, slow);
            assert!(sent.with_key);
            Some("Why it stopped.")
        });
        let message = "Why it stopped.".into();
        assert_eq!(assistant.state().status, Status::Failed { message });
        let mut sink = tokio::io::sink();
        let closed = tokio::io::copy(&mut stream, &mut sink);
        tokio::time::timeout(Duration::from_secs(5), closed)
            .await
            .expect("the connection should be closed")
            .unwrap();
    }

    #[tokio::test]
    async fn ignores_a_late_answer() {
        let assistant = Assistant::new(|_| {});
        assistant.ask(page("old"), || Err("first".into()));
        assistant.ask(page("new"), || Err("second".into()));
        // As if the first request had finished just as it was aborted.
        assistant.finish(1, Ok(Answers { questions: vec![] }));
        let message = "second".into();
        assert_eq!(assistant.state().status, Status::Failed { message });
    }
}
