//! Every provider with an OpenAI-compatible API.

use std::time::Duration;

use reqwest::{Client, RequestBuilder, redirect};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Answers, CUT_OFF, DECLINED, INSTRUCTIONS, TIMED_OUT, TIMEOUT, Target, UNREACHABLE, WRONG_FORM,
    status_error,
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
    let request = client(TIMEOUT)?.get(format!("{address}/models"));
    let list: ModelList = serde_json::from_value(send(request, key).await?)
        .map_err(|_| WRONG_FORM.to_owned())?;
    Ok(list.data.into_iter().map(|model| model.id).collect())
}

pub async fn ask(target: &Target, message: &str, timeout: Duration) -> Result<Answers, String> {
    // Only these two fields: some models reject any extra setting.
    let body = json!({
        "model": target.model,
        "messages": [
            { "role": "system", "content": format!("{INSTRUCTIONS}\n\n{JSON_FORM}") },
            { "role": "user", "content": message },
        ],
    });
    let request = client(timeout)?
        .post(format!("{}/chat/completions", target.address))
        .json(&body);
    let key = target.key.as_deref();
    read_reply(&send(request, key).await?, key)
}

fn client(timeout: Duration) -> Result<Client, String> {
    // A redirect could carry the key or the page to another service.
    Client::builder()
        .timeout(timeout)
        .redirect(redirect::Policy::none())
        .build()
        .map_err(|e| format!("Can't set up the connection: {e}"))
}

/// Sends a request with the key, if there is one, and returns the JSON reply.
async fn send(mut request: RequestBuilder, key: Option<&str>) -> Result<Value, String> {
    if let Some(key) = key {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.map_err(explain)?;
    let status = response.status();
    if !status.is_success() {
        let body = response.json::<Value>().await.ok();
        let detail = body.as_ref().and_then(error_text);
        return Err(status_error(status.as_u16(), detail, key));
    }
    response.json().await.map_err(explain)
}

fn read_reply(body: &Value, key: Option<&str>) -> Result<Answers, String> {
    let Some(choice) = body.pointer("/choices/0") else {
        // Some services report an error with a success status.
        return Err(match error_text(body) {
            Some(detail) => status_error(200, Some(detail), key),
            None => WRONG_FORM.into(),
        });
    };
    let message = &choice["message"];
    if message["refusal"].as_str().is_some_and(|r| !r.is_empty()) {
        return Err(DECLINED.into());
    }
    // Gemini doesn't document its reasons, so an unknown one is not an error.
    match choice["finish_reason"].as_str() {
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
    message["content"]
        .as_str()
        .and_then(find_answers)
        .ok_or_else(|| WRONG_FORM.into())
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

fn explain(error: reqwest::Error) -> String {
    if error.is_timeout() {
        TIMED_OUT.into()
    } else if error.is_decode() {
        WRONG_FORM.into()
    } else {
        UNREACHABLE.into()
    }
}
