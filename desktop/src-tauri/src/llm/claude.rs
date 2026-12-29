//! Claude, through Anthropic's official crate.

use std::time::Duration;

use anthropic::types::messages::{
    JsonOutputFormat, MessageCreateParams, MessageParam, OutputConfig, OutputError, StopReason,
};
use anthropic::types::models::ModelListParams;
use anthropic::{CallError, Client, ClientBuilder, StreamError};

use crate::settings::on_this_computer;

use super::{
    Answers, CUT_OFF, DECLINED, INSTRUCTIONS, INTERRUPTED, SILENT, TIMED_OUT, TIMEOUT, Target,
    UNREACHABLE, WRONG_FORM, reported_error, status_error,
};

/// Room for a page with many questions, including the model's thinking.
const MAX_TOKENS: i64 = 32_000;

fn client(address: &str, key: &str, timeout: Duration, retries: u32) -> Result<Client, String> {
    // `new`, not `from_env`: only the saved settings decide where the key goes.
    let mut builder = ClientBuilder::new();
    // A proxy would get the key in plain text from a request to this computer.
    if on_this_computer(address) {
        builder = builder.no_proxy();
    }
    builder
        .api_key(key)
        .base_url(address)
        // Until the reply starts, and then between its parts, pings included.
        .timeout(timeout)
        .read_timeout(timeout)
        .max_retries(retries)
        .max_redirects(0)
        .build()
        .map_err(|e| format!("Can't set up the Claude client: {e}"))
}

pub async fn ask(target: &Target, message: &str, silence: Duration) -> Result<Answers, String> {
    let key = target.key.as_deref().unwrap_or_default();
    // No retry: a second attempt would double the wait and could be billed twice.
    let client = client(&target.address, key, silence, 0)?;
    let params = MessageCreateParams::new(
        target.model.clone(),
        [MessageParam::user(message)],
        MAX_TOKENS,
    )
    .system(INSTRUCTIONS)
    .output_config(OutputConfig::new().format(JsonOutputFormat::for_type::<Answers>()));
    let reply = client
        .messages()
        .create_stream(params)
        .accumulate()
        .await
        .map_err(|e| match e {
            CallError::Timeout(_) => SILENT.into(),
            e => explain(e, key),
        })?
        .final_message()
        .await
        .map_err(|e| explain_stream(e, key))?;
    // The error can quote the reply, so it is replaced, not shown or logged.
    reply.parse_output::<Answers>().map_err(|e| {
        match e {
            OutputError::Refusal(_) => DECLINED,
            OutputError::Stopped {
                reason: StopReason::MaxTokens | StopReason::ModelContextWindowExceeded,
                ..
            } => CUT_OFF,
            // The stream ended without saying why.
            OutputError::Incomplete { .. } => INTERRUPTED,
            _ => WRONG_FORM,
        }
        .to_owned()
    })
}

fn explain_stream(error: StreamError, key: &str) -> String {
    match error {
        StreamError::Event(e) => reported_error(None, e.message(), Some(key)),
        StreamError::Timeout(_) => SILENT.into(),
        StreamError::Connection(_) => INTERRUPTED.into(),
        _ => WRONG_FORM.into(),
    }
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
