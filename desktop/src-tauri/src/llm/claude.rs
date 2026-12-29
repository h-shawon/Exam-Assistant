//! Claude, through Anthropic's official crate.

use anthropic::types::models::ModelListParams;
use anthropic::{CallError, ClientBuilder};

use super::{TIMED_OUT, TIMEOUT, UNREACHABLE, WRONG_FORM, status_error};

pub async fn list_models(address: &str, key: &str) -> Result<Vec<String>, String> {
    // `new`, not `from_env`: only the saved settings decide where the key goes.
    let client = ClientBuilder::new()
        .api_key(key)
        .base_url(address)
        .timeout(TIMEOUT)
        .max_retries(1)
        .max_redirects(0)
        .build()
        .map_err(|e| format!("Can't set up the Claude client: {e}"))?;

    let mut pages = client
        .models()
        .list(ModelListParams::new().limit(1000))
        .auto_pager();
    let mut models = Vec::new();
    while let Some(model) = pages.try_next().await.map_err(|e| explain(e, key))? {
        models.push(model.id.to_string());
    }
    Ok(models)
}

fn explain(error: CallError, key: &str) -> String {
    match error {
        CallError::Api(e) => status_error(e.status().as_u16(), e.message(), Some(key)),
        CallError::Timeout(_) => TIMED_OUT.into(),
        CallError::Connection(_) => UNREACHABLE.into(),
        _ => WRONG_FORM.into(),
    }
}
