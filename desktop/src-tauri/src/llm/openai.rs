//! Every provider with an OpenAI-compatible API.

use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use reqwest::{Client, ClientBuilder, RequestBuilder, Response, redirect};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::settings::on_this_computer;

use super::{
    Answers, CUT_OFF, DECLINED, INSTRUCTIONS, INTERRUPTED, OCR_INSTRUCTIONS, Reading, SILENT,
    TIMED_OUT, TIMEOUT, Target, UNREACHABLE, UNREAD, WRONG_FORM, reported_error, status_error,
};

/// Not every service can force JSON, so the instructions describe it.
const JSON_FORM: &str = r#"Reply with one JSON object and nothing else, in this form:
{"questions": [{"question": "…", "answer": "…", "explanation": "…"}]}"#;

#[derive(Deserialize)]
struct ModelList {
    data: Vec<Model>,
}

#[derive(Deserialize)]
struct Model {
    id: String,
}

pub async fn list_models(address: &str, key: Option<&str>) -> Result<Vec<String>, String> {
    let client = build(Client::builder().timeout(TIMEOUT), address)?;
    let request = client.get(format!("{address}/models"));
    let response = send(request, key).await.map_err(|e| e.message())?;
    let list: ModelList = response
        .json()
        .await
        .map_err(|e| Failure::from(e).message())?;
    Ok(list.data.into_iter().map(|model| model.id).collect())
}

pub async fn ask(target: &Target, message: &str, silence: Duration) -> Result<Answers, String> {
    // Nothing else: some models reject any extra setting.
    let body = json!({
        "model": target.model,
        "messages": [
            { "role": "system", "content": format!("{INSTRUCTIONS}\n\n{JSON_FORM}") },
            { "role": "user", "content": message },
        ],
        "stream": true,
    });
    // A limit on each wait, not on the whole reply.
    let request = build(Client::builder().read_timeout(silence), &target.address)?
        .post(format!("{}/chat/completions", target.address))
        .json(&body);
    let key = target.key.as_deref();
    let response = send(request, key).await.map_err(|e| match e {
        Failure::Timeout => SILENT.into(),
        e => e.message(),
    })?;
    read_response(response, key).await
}

/// Reads text from a screenshot with an OpenAI-compatible model that accepts images.
pub async fn read_image(
    target: &Target,
    image: &[u8],
    media: &str,
    timeout: Duration,
) -> Result<Reading, String> {
    let model = target.model.as_str();
    let data = STANDARD.encode(image);
    let body = json!({
        "model": model,
        "messages": [{
            "role": "user",
            "content": [
                { "type": "text", "text": OCR_INSTRUCTIONS },
                { "type": "image_url", "image_url": { "url": format!("data:{media};base64,{data}") } },
            ],
        }],
    });
    let request = build(Client::builder().timeout(timeout), &target.address)?
        .post(format!("{}/chat/completions", target.address))
        .json(&body);
    let key = target.key.as_deref();
    let slow = |e| match e {
        Failure::Timeout => UNREAD.into(),
        e => e.message(),
    };
    let response = send(request, key).await.map_err(slow)?;
    let body: Value = response
        .json()
        .await
        .map_err(|e| slow(Failure::from(e)))?;
    if !body["error"].is_null() {
        return Err(error_in(&body, key));
    }
    let Some(choice) = body.pointer("/choices/0") else {
        return Err(WRONG_FORM.into());
    };
    let message = &choice["message"];
    if message["refusal"]
        .as_str()
        .is_some_and(|refusal| !refusal.is_empty())
    {
        return Err(DECLINED.into());
    }
    let finish = choice["finish_reason"].as_str();
    if finish == Some("content_filter") {
        return Err(DECLINED.into());
    }
    Ok(Reading {
        text: message["content"].as_str().unwrap_or_default().to_owned(),
        cut_off: finish == Some("length"),
    })
}

fn build(mut builder: ClientBuilder, address: &str) -> Result<Client, String> {
    // A proxy would get the key in plain text from a request to this computer.
    if on_this_computer(address) {
        builder = builder.no_proxy();
    }
    // A redirect could carry the key or the page to another service.
    builder
        .redirect(redirect::Policy::none())
        .build()
        .map_err(|e| format!("Can't set up the connection: {e}"))
}

/// Why a request got no successful response.
enum Failure {
    Timeout,
    Unreachable,
    Other(String),
}

impl Failure {
    fn message(self) -> String {
        match self {
            Self::Timeout => TIMED_OUT.into(),
            Self::Unreachable => UNREACHABLE.into(),
            Self::Other(message) => message,
        }
    }
}

impl From<reqwest::Error> for Failure {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else if error.is_decode() {
            Self::Other(WRONG_FORM.into())
        } else {
            Self::Unreachable
        }
    }
}

/// Sends a request with the key, if there is one, and checks the status.
async fn send(mut request: RequestBuilder, key: Option<&str>) -> Result<Response, Failure> {
    if let Some(key) = key {
        request = request.bearer_auth(key);
    }
    let response = request.send().await?;
    let status = response.status();
    if !status.is_success() {
        let body = response.json::<Value>().await.ok();
        let detail = body.as_ref().and_then(error_text);
        return Err(Failure::Other(status_error(status.as_u16(), detail, key)));
    }
    Ok(response)
}

/// The parts of a streamed reply.
#[derive(Default)]
struct Streamed {
    content: String,
    refusal: String,
    finish: Option<String>,
    done: bool,
    /// Whether anything looked like server-sent events.
    events: bool,
}

impl Streamed {
    /// Takes one line of server-sent events. Comments such as keep-alives,
    /// other fields and reasoning are skipped.
    fn line(&mut self, line: &[u8], key: Option<&str>) -> Result<(), String> {
        let field = [&b":"[..], b"event:", b"data:"];
        self.events |= field.iter().any(|start| line.starts_with(start));
        let Some(data) = line.strip_prefix(b"data:") else {
            return Ok(());
        };
        let data = data.trim_ascii();
        if data == b"[DONE]" {
            self.done = true;
        }
        if self.done || data.is_empty() {
            return Ok(());
        }
        let chunk: Value = serde_json::from_slice(data).map_err(|_| WRONG_FORM.to_owned())?;
        if !chunk["error"].is_null() {
            return Err(error_in(&chunk, key));
        }
        let choice = &chunk["choices"][0];
        let delta = &choice["delta"];
        self.content.push_str(delta["content"].as_str().unwrap_or_default());
        self.refusal.push_str(delta["refusal"].as_str().unwrap_or_default());
        if let Some(reason) = choice["finish_reason"].as_str().filter(|r| !r.is_empty()) {
            self.finish = Some(reason.to_owned());
        }
        Ok(())
    }

    /// Whether nothing more is needed.
    fn ended(&self) -> bool {
        self.done || self.finish.is_some()
    }
}

/// Reads a streamed reply, or a normal one from a service that ignored the
/// request to stream.
async fn read_response(mut response: Response, key: Option<&str>) -> Result<Answers, String> {
    let mut streamed = Streamed::default();
    let mut buffer = Vec::new();
    // Decided by the first character, because not every service labels its reply.
    let mut normal = None;
    while !streamed.ended() {
        let chunk = response.chunk().await.map_err(|e| {
            let message = if e.is_timeout() { SILENT } else { INTERRUPTED };
            message.to_owned()
        })?;
        let Some(chunk) = chunk else { break };
        buffer.extend_from_slice(&chunk);
        if normal.is_none() {
            normal = buffer.trim_ascii_start().first().map(|first| *first == b'{');
        }
        if normal == Some(false) {
            while let Some(end) = buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = buffer.drain(..=end).collect();
                streamed.line(line.trim_ascii_end(), key)?;
            }
        }
    }
    if normal == Some(true) {
        let body = serde_json::from_slice(&buffer).map_err(|_| WRONG_FORM.to_owned())?;
        return read_reply(&body, key);
    }
    // The last line may lack its line break, or may have arrived only in part.
    match streamed.line(buffer.trim_ascii_end(), key) {
        Err(error) if error != WRONG_FORM => return Err(error),
        _ => {}
    }
    if !streamed.ended() {
        let message = if streamed.events { INTERRUPTED } else { WRONG_FORM };
        return Err(message.into());
    }
    finished(&streamed.content, &streamed.refusal, streamed.finish.as_deref())
}

fn read_reply(body: &Value, key: Option<&str>) -> Result<Answers, String> {
    let Some(choice) = body.pointer("/choices/0") else {
        // Some services report an error with a success status.
        return Err(match body["error"].is_null() {
            false => error_in(body, key),
            true => WRONG_FORM.into(),
        });
    };
    let message = &choice["message"];
    finished(
        message["content"].as_str().unwrap_or_default(),
        message["refusal"].as_str().unwrap_or_default(),
        choice["finish_reason"].as_str(),
    )
}

fn error_in(body: &Value, key: Option<&str>) -> String {
    let code = body["error"]["code"].as_u64().and_then(|c| u16::try_from(c).ok());
    reported_error(code, error_text(body), key)
}

fn finished(content: &str, refusal: &str, finish: Option<&str>) -> Result<Answers, String> {
    if !refusal.is_empty() {
        return Err(DECLINED.into());
    }
    // Gemini doesn't document its reasons, so an unknown one is not an error.
    match finish {
        Some("length") => return Err(CUT_OFF.into()),
        Some("content_filter") => return Err(DECLINED.into()),
        Some("insufficient_system_resource") => {
            return Err("The provider ran out of capacity. Try again later.".into());
        }
        Some("aborted" | "error") => {
            return Err("The provider stopped before the answer was complete.".into());
        }
        _ => {}
    }
    find_answers(content).ok_or_else(|| WRONG_FORM.into())
}

/// Finds the JSON object in a reply that may hold reasoning, code fences or
/// other text around it.
fn find_answers(text: &str) -> Option<Answers> {
    let text = if let Some(reasoning) = text.trim_start().strip_prefix("<think>") {
        reasoning.split_once("</think>")?.1 // `None` if it never ended.
    } else if !text.contains("<think>") {
        // Some models leave out the opening tag.
        text.rsplit_once("</think>").map_or(text, |(_, rest)| rest)
    } else {
        text
    };
    text.match_indices('{').find_map(|(start, _)| {
        serde_json::Deserializer::from_str(&text[start..])
            .into_iter::<Answers>()
            .next()?
            .ok()
    })
}

/// Reads `{"error": {"message": …}}`, the same inside a list (Gemini), and
/// `{"error": "…"}`.
fn error_text(body: &Value) -> Option<&str> {
    let error = body.get(0).unwrap_or(body).get("error")?;
    error.get("message").unwrap_or(error).as_str()
}
