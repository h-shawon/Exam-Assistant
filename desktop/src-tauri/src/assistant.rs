//! What the app is doing with the latest page.

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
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

#[derive(Debug, Clone, Default, Serialize)]
pub struct AssistantState {
    pub page: Option<Page>,
    #[serde(flatten)]
    pub status: Status,
}

type OnChange = dyn Fn(&AssistantState) + Send + Sync;

#[derive(Default)]
struct Inner {
    state: AssistantState,
    /// Goes up with each page, so that an old answer can be recognised.
    number: u64,
    request: Option<(AbortHandle, Sent)>,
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
        self.start(&mut inner, page, target);
    }

    /// Asks about the same page again, if the last request failed. Must be
    /// called inside a Tokio runtime.
    pub fn retry(&self, target: impl FnOnce() -> Result<Target, String>) {
        let mut inner = self.inner.lock().unwrap();
        // Checked under the lock, so that a page that just arrived is not replaced.
        if !matches!(inner.state.status, Status::Failed { .. }) {
            return;
        }
        if let Some(page) = inner.state.page.clone() {
            self.start(&mut inner, page, target);
        }
    }

    fn start(
        &self,
        inner: &mut Inner,
        page: Page,
        target: impl FnOnce() -> Result<Target, String>,
    ) {
        inner.number += 1;
        if let Some((old, _)) = inner.request.take() {
            old.abort();
        }
        inner.state = AssistantState {
            page: Some(page.clone()),
            status: Status::Thinking { since: now() },
        };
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

    /// Stops the request that is running, if there is one.
    pub fn cancel(&self) {
        self.review(|_| Some("You cancelled the request."));
    }

    /// Stops the running request if `reason` gives one for it.
    pub fn review(&self, reason: impl FnOnce(&Sent) -> Option<&'static str>) {
        let mut inner = self.inner.lock().unwrap();
        let Some(message) = inner.request.as_ref().and_then(|(_, sent)| reason(sent)) else {
            return;
        };
        if let Some((request, _)) = inner.request.take() {
            request.abort();
        }
        // The task may be past the point where aborting stops it.
        inner.number += 1;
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

fn now() -> u64 {
    let since_1970 = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    since_1970.as_millis() as u64
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::net::TcpListener;

    use super::*;
    use crate::llm::tests::{fake, page, reply, target};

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
