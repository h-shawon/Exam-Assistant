//! Claude, through Anthropic's official crate.

use std::time::Duration;

use anthropic::types::messages::{
    MessageCreateParams, MessageParam, OutputError, StopReason,
};
use anthropic::types::models::ModelListParams;
use anthropic::{CallError, Client, ClientBuilder};

use super::{
    Answers, CUT_OFF, DECLINED, INSTRUCTIONS, TIMED_OUT, TIMEOUT, Target, UNREACHABLE, WRONG_FORM,
    status_error,
};

/// The SDK refuses larger replies without streaming above 21,333.
const MAX_TOKENS: i64 = 16_000;

fn client(address: &str, key: &str, timeout: Duration, retries: u32) -> Result<Client, String> {
    // `new`, not `from_env`: only the saved settings decide where the key goes.
    ClientBuilder::new()
        .api_key(key)
        .base_url(address)
        .timeout(timeout)
        .max_retries(retries)
        .max_redirects(0)
        .build()
        .map_err(|e| format!("Can't set up the Claude client: {e}"))
}

pub async fn ask(target: &Target, message: &str, timeout: Duration) -> Result<Answers, String> {
    let key = target.key.as_deref().unwrap_or_default();
    // No retry: a second attempt would double the wait and could be billed twice.
    let client = client(&target.address, key, timeout, 0)?;
    let params = MessageCreateParams::new(
        target.model.clone(),
        [MessageParam::user(message)],
        MAX_TOKENS,
    )
    .system(INSTRUCTIONS);
    let reply = client
        .messages()
        .parse::<Answers>(params)
        .await
        .map_err(|e| explain(e, key))?;
    // The error can quote the reply, so it is replaced, not shown or logged.
    reply.parsed_output.map_err(|e| {
        match e {
            OutputError::Refusal(_) => DECLINED,
            OutputError::Stopped {
                reason: StopReason::MaxTokens | StopReason::ModelContextWindowExceeded,
                ..
            } => CUT_OFF,
            _ => WRONG_FORM,
        }
        .to_owned()
    })
}

pub async fn list_models(address: &str, key: &str) -> Result<Vec<String>, String> {
    let client = client(address, key, TIMEOUT, 1)?;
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
