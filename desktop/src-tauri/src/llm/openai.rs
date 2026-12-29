//! Every provider with an OpenAI-compatible API.

use reqwest::{Client, redirect};
use serde::Deserialize;
use serde_json::Value;

use super::{TIMED_OUT, TIMEOUT, UNREACHABLE, WRONG_FORM, status_error};

#[derive(Deserialize)]
struct ModelList {
    data: Vec<Model>,
}

#[derive(Deserialize)]
struct Model {
    id: String,
}

pub async fn list_models(address: &str, key: Option<&str>) -> Result<Vec<String>, String> {
    // A redirect could carry the key or the page to another service.
    let client = Client::builder()
        .timeout(TIMEOUT)
        .redirect(redirect::Policy::none())
        .build()
        .map_err(|e| format!("Can't set up the connection: {e}"))?;

    let mut request = client.get(format!("{address}/models"));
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
    let list: ModelList = response.json().await.map_err(explain)?;
    Ok(list.data.into_iter().map(|model| model.id).collect())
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
