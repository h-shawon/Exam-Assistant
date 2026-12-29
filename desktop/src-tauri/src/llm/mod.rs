//! Calls to the chosen LLM provider. Only this module talks to it.

mod claude;
mod openai;
#[cfg(test)]
mod tests;

use std::time::Duration;

use crate::settings::Provider;

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_DETAIL_CHARS: usize = 300;

const UNREACHABLE: &str = "Can't reach the provider. Check the address and your connection.";
const TIMED_OUT: &str = "The provider took too long to answer.";
const WRONG_FORM: &str = "The provider's answer was not in the expected form.";

/// The names of the models at `address`, sorted.
pub async fn list_models(
    provider: Provider,
    address: &str,
    key: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut models = match provider {
        Provider::Claude => claude::list_models(address, key.unwrap_or_default()).await?,
        _ => openai::list_models(address, key).await?,
    };
    if provider == Provider::Gemini {
        for model in &mut models {
            if let Some(name) = model.strip_prefix("models/") {
                *model = name.to_owned();
            }
        }
    }
    models.sort();
    models.dedup();
    Ok(models)
}

/// Explains an error status, adding what the provider said without the key.
fn status_error(status: u16, detail: Option<&str>, key: Option<&str>) -> String {
    let mut message = match status {
        300..=399 => "The provider answered with a redirect, which is not followed.".to_owned(),
        401 | 403 => "The key was rejected.".to_owned(),
        402 | 429 => "A limit or your credit has been reached.".to_owned(),
        404 => "Nothing was found at this address.".to_owned(),
        _ => format!("The provider returned error {status}."),
    };
    if let Some(detail) = detail {
        let detail = match key {
            Some(key) if !key.is_empty() => detail.replace(key, "***"),
            _ => detail.to_owned(),
        };
        message.push(' ');
        message.extend(detail.chars().take(MAX_DETAIL_CHARS));
    }
    message
}
