//! The chosen LLM provider, with a model and an API key for each provider.
//!
//! Keys stay in Rust. The window gets a [`SettingsView`], which can only say
//! whether a key is saved. The types that hold keys don't derive `Debug`, so a
//! key can't end up in a log by accident.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::llm::Target;

const FILE: &str = "settings.json";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    Claude,
    OpenAi,
    Gemini,
    OpenRouter,
    Groq,
    DeepSeek,
    Custom,
}

impl Provider {
    const ALL: [Self; 7] = [
        Self::Claude,
        Self::OpenAi,
        Self::Gemini,
        Self::OpenRouter,
        Self::Groq,
        Self::DeepSeek,
        Self::Custom,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::OpenAi => "OpenAI",
            Self::Gemini => "Gemini",
            Self::OpenRouter => "OpenRouter",
            Self::Groq => "Groq",
            Self::DeepSeek => "DeepSeek",
            Self::Custom => "Other (OpenAI-compatible)",
        }
    }

    /// `None` for a custom service, whose address the user types.
    fn address(self) -> Option<&'static str> {
        match self {
            Self::Claude => Some("https://api.anthropic.com"),
            Self::OpenAi => Some("https://api.openai.com/v1"),
            Self::Gemini => Some("https://generativelanguage.googleapis.com/v1beta/openai"),
            Self::OpenRouter => Some("https://openrouter.ai/api/v1"),
            Self::Groq => Some("https://api.groq.com/openai/v1"),
            Self::DeepSeek => Some("https://api.deepseek.com"),
            Self::Custom => None,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Entry {
    key: Option<String>,
    model: String,
}

/// What is saved in the file.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    provider: Provider,
    providers: BTreeMap<Provider, Entry>,
    custom_address: String,
}

/// What the window sends to save.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsInput {
    provider: Provider,
    model: String,
    /// Empty keeps the saved key.
    key: String,
    /// Only used for a custom service.
    custom_address: String,
}

/// What the window may know.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    provider: Provider,
    providers: Vec<ProviderView>,
    custom_address: String,
    warning: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderView {
    id: Provider,
    name: &'static str,
    address: Option<&'static str>,
    model: String,
    has_key: bool,
}

pub struct Store {
    path: PathBuf,
    settings: Mutex<Settings>,
    /// Set if the saved file could not be used at startup.
    warning: Mutex<Option<String>>,
    /// Why the file can't be read. It is then left alone and nothing is saved.
    unreadable: Option<String>,
}

/// What a running request was started with.
pub struct Sent {
    pub provider: Provider,
    pub address: String,
    pub with_key: bool,
}

impl Store {
    /// Reads the settings in `dir`. A damaged file is moved aside, not deleted.
    /// A file that can't be read is left as it is, and the reason is kept.
    pub fn load(dir: &Path) -> Self {
        let path = dir.join(FILE);
        let (mut settings, mut warning, mut unreadable) = (Settings::default(), None, None);
        let failed = |e: io::Error| {
            format!(
                "Can't read the settings file {}: {e}. It was left as it is, and nothing \
                 can be saved until you fix it and restart the app.",
                path.display()
            )
        };
        match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(saved) => settings = saved,
                Err(_) => {
                    let aside = path.with_extension("json.damaged");
                    match fs::rename(&path, &aside) {
                        Ok(()) => {
                            warning = Some(format!(
                                "The saved settings were damaged, so they were moved to {}. \
                                 That file may contain API keys. Removing a saved key also \
                                 deletes it.",
                                aside.display()
                            ));
                        }
                        Err(e) => unreadable = Some(failed(e)),
                    }
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => unreadable = Some(failed(e)),
        }
        Self {
            path,
            settings: Mutex::new(settings),
            warning: Mutex::new(warning.or_else(|| unreadable.clone())),
            unreadable,
        }
    }

    pub fn view(&self) -> SettingsView {
        self.view_of(&self.settings.lock().unwrap())
    }

    fn view_of(&self, settings: &Settings) -> SettingsView {
        let providers = Provider::ALL
            .into_iter()
            .map(|id| {
                let entry = settings.providers.get(&id);
                ProviderView {
                    id,
                    name: id.name(),
                    address: id.address(),
                    model: entry.map(|e| e.model.clone()).unwrap_or_default(),
                    has_key: entry.is_some_and(|e| e.key.is_some()),
                }
            })
            .collect();
        SettingsView {
            provider: settings.provider,
            providers,
            custom_address: settings.custom_address.clone(),
            warning: self.warning.lock().unwrap().clone(),
        }
    }

    /// Where to reach a provider and with which key, from what is saved.
    pub fn connection(&self, provider: Provider) -> Result<(String, Option<String>), String> {
        self.readable()?;
        let settings = self.settings.lock().unwrap();
        let key = settings.providers.get(&provider).and_then(|e| e.key.clone());
        Self::reach(&settings, provider, key)
    }

    fn reach(
        settings: &Settings,
        provider: Provider,
        key: Option<String>,
    ) -> Result<(String, Option<String>), String> {
        // Keys are letters, digits and punctuation. Anything else is a bad paste.
        if key.as_ref().is_some_and(|k| !k.bytes().all(|b| b.is_ascii_graphic())) {
            return Err(
                "The API key contains characters that aren't allowed. Paste it again in Settings."
                    .into(),
            );
        }
        let address = match provider.address() {
            Some(_) if key.is_none() => {
                return Err(format!(
                    "No API key is saved for {}. Add one in Settings.",
                    provider.name()
                ));
            }
            Some(address) => address.to_owned(),
            None if settings.custom_address.is_empty() => {
                return Err("No address is saved. Add one in Settings.".into());
            }
            None => settings.custom_address.clone(),
        };
        Ok((address, key))
    }

    /// Where to send a page: the selected provider and its model.
    pub fn target(&self) -> Result<Target, String> {
        self.readable()?;
        let settings = self.settings.lock().unwrap();
        let provider = settings.provider;
        let entry = settings.providers.get(&provider);
        let key = entry.and_then(|e| e.key.clone());
        let (address, key) = Self::reach(&settings, provider, key)?;
        let model = entry.map(|e| e.model.clone()).unwrap_or_default();
        if model.is_empty() {
            return Err("No model is chosen. Pick one in Settings.".into());
        }
        Ok(Target {
            provider,
            address,
            key,
            model,
        })
    }

    fn readable(&self) -> Result<(), String> {
        match &self.unreadable {
            Some(reason) => Err(reason.clone()),
            None => Ok(()),
        }
    }

    /// Why a running request should stop, given what is saved now.
    pub fn stop_reason(&self, sent: &Sent) -> Option<&'static str> {
        let settings = self.settings.lock().unwrap();
        let address = sent.provider.address().unwrap_or(&settings.custom_address);
        let entry = settings.providers.get(&sent.provider);
        if settings.provider != sent.provider || address != sent.address {
            Some("Stopped because the provider was changed.")
        } else if sent.with_key && entry.is_none_or(|e| e.key.is_none()) {
            Some("Stopped because its API key was removed.")
        } else {
            None
        }
    }

    /// Saves the input and selects its provider. Nothing changes on an error.
    pub fn save(&self, input: SettingsInput) -> Result<SettingsView, String> {
        let mut saved = self.settings.lock().unwrap();
        let mut next = saved.clone();
        next.provider = input.provider;

        if input.provider == Provider::Custom {
            let address = check_address(&input.custom_address)?;
            // A key belongs to one service, so it must not follow to another.
            if address != next.custom_address {
                next.providers.entry(Provider::Custom).or_default().key = None;
                next.custom_address = address;
            }
        }

        let entry = next.providers.entry(input.provider).or_default();
        entry.model = input.model.trim().to_owned();
        let key = input.key.trim();
        if !key.is_empty() {
            entry.key = Some(key.to_owned());
        }

        self.commit(&mut saved, next)
    }

    /// Deletes the saved key of one provider and leaves everything else.
    pub fn remove_key(&self, provider: Provider) -> Result<SettingsView, String> {
        let mut saved = self.settings.lock().unwrap();
        let mut next = saved.clone();
        if let Some(entry) = next.providers.get_mut(&provider) {
            entry.key = None;
        }
        self.commit(&mut saved, next)?;
        // A damaged file that was set aside may still hold the key.
        let damaged = self.path.with_extension("json.damaged");
        match fs::remove_file(&damaged) {
            Ok(()) => *self.warning.lock().unwrap() = None,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!(
                    "Removed the key, but can't delete {}, which may hold it: {e}",
                    damaged.display()
                ));
            }
        }
        Ok(self.view_of(&saved))
    }

    /// Writes `next` to the file and only then makes it current.
    fn commit(&self, saved: &mut Settings, next: Settings) -> Result<SettingsView, String> {
        self.readable()?;
        write(&self.path, &next).map_err(|e| format!("Can't save the settings: {e}"))?;
        *saved = next;
        Ok(self.view_of(saved))
    }
}

/// Whether the address is this computer: localhost, 127.0.0.1 or [::1].
pub fn on_this_computer(address: &str) -> bool {
    Url::parse(address).is_ok_and(|url| match url.host() {
        Some(Host::Domain(domain)) => domain == "localhost",
        Some(Host::Ipv4(ip)) => ip.octets() == [127, 0, 0, 1],
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    })
}

/// Returns the address in a standard form if a key may be sent to it.
fn check_address(input: &str) -> Result<String, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Type the address of the service.".into());
    }
    let url = Url::parse(input)
        .map_err(|_| "That is not a full address, such as https://example.com/v1.")?;
    if !(url.scheme() == "https" || url.scheme() == "http" && on_this_computer(input)) {
        return Err("The address must use https, unless it is on this computer.".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Leave the user name and password out of the address.".into());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("The address can't contain ? or #.".into());
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// Writes a temporary file and renames it, so a crash can't damage the old one.
fn write(path: &Path, settings: &Settings) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(settings)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let temporary = path.with_extension("json.tmp");
    // A leftover from a crash could have other permissions.
    match fs::remove_file(&temporary) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temporary)?;
    file.write_all(&json)?;
    file.sync_all()?;
    fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder that is removed when the test ends.
    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("settings-test-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn input(provider: Provider, model: &str, key: &str, address: &str) -> SettingsInput {
        SettingsInput {
            provider,
            model: model.into(),
            key: key.into(),
            custom_address: address.into(),
        }
    }

    fn key(store: &Store, provider: Provider) -> Option<String> {
        let settings = store.settings.lock().unwrap();
        settings.providers.get(&provider)?.key.clone()
    }

    #[test]
    fn keeps_a_key_and_model_for_each_provider() {
        let dir = Dir::new("per-provider");
        let store = Store::load(&dir.0);
        store.save(input(Provider::OpenAi, "a", "key-a", "")).unwrap();
        store.save(input(Provider::Groq, "b", "key-b", "")).unwrap();
        store.save(input(Provider::DeepSeek, "d", "key-d", "")).unwrap();
        // An empty key field keeps the saved key.
        store.save(input(Provider::OpenAi, "c", "", "")).unwrap();

        let reloaded = Store::load(&dir.0);
        assert_eq!(key(&reloaded, Provider::OpenAi).as_deref(), Some("key-a"));
        assert_eq!(key(&reloaded, Provider::Groq).as_deref(), Some("key-b"));
        assert_eq!(key(&reloaded, Provider::DeepSeek).as_deref(), Some("key-d"));
        let settings = reloaded.settings.lock().unwrap();
        assert!(settings.provider == Provider::OpenAi);
        assert_eq!(settings.providers[&Provider::OpenAi].model, "c");
        assert_eq!(settings.providers[&Provider::Groq].model, "b");
        assert_eq!(settings.providers[&Provider::DeepSeek].model, "d");
    }

    #[test]
    fn connects_only_with_what_is_saved() {
        let dir = Dir::new("connection");
        let store = Store::load(&dir.0);
        assert!(store.connection(Provider::OpenAi).is_err());
        assert!(store.connection(Provider::Custom).is_err());

        store.save(input(Provider::OpenAi, "", "key-o", "")).unwrap();
        let address = "http://localhost:11434/v1";
        store.save(input(Provider::Custom, "", "", address)).unwrap();

        let (openai, key) = store.connection(Provider::OpenAi).unwrap();
        assert_eq!(openai, "https://api.openai.com/v1");
        assert_eq!(key.as_deref(), Some("key-o"));
        let custom = store.connection(Provider::Custom).unwrap();
        assert!(custom == (address.to_owned(), None));
    }

    #[test]
    fn says_what_is_missing_before_a_page_can_be_sent() {
        let dir = Dir::new("target");
        let store = Store::load(&dir.0);
        let error = |store: &Store| store.target().err().unwrap();
        assert!(error(&store).starts_with("No API key is saved for Claude."));
        store.save(input(Provider::Claude, "", "k", "")).unwrap();
        assert!(error(&store).starts_with("No model is chosen."));
        store.save(input(Provider::Claude, "m", "", "")).unwrap();
        let target = store.target().unwrap();
        assert_eq!(target.model, "m");
        assert_eq!(target.key.as_deref(), Some("k"));
    }

    #[test]
    fn removes_the_key_of_one_provider_only() {
        let dir = Dir::new("remove");
        let store = Store::load(&dir.0);
        let address = "https://one.example/v1";
        store.save(input(Provider::Custom, "c", "key-c", address)).unwrap();
        store.save(input(Provider::DeepSeek, "d", "key-d", "")).unwrap();
        store.save(input(Provider::Groq, "g", "key-g", "")).unwrap();

        store.remove_key(Provider::DeepSeek).unwrap();
        // Removing a key that was never saved is not an error.
        store.remove_key(Provider::Claude).unwrap();

        let reloaded = Store::load(&dir.0);
        assert_eq!(key(&reloaded, Provider::DeepSeek), None);
        assert_eq!(key(&reloaded, Provider::Groq).as_deref(), Some("key-g"));
        assert_eq!(key(&reloaded, Provider::Custom).as_deref(), Some("key-c"));
        let settings = reloaded.settings.lock().unwrap();
        assert!(settings.provider == Provider::Groq);
        assert_eq!(settings.providers[&Provider::DeepSeek].model, "d");
        assert_eq!(settings.custom_address, address);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir = Dir::new("mode");
        fs::create_dir_all(&dir.0).unwrap();
        // Neither an old file nor a leftover one may pass on looser permissions.
        for name in [FILE, "settings.json.tmp"] {
            let path = dir.0.join(name);
            fs::write(&path, "{}").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        }

        let store = Store::load(&dir.0);
        store.save(input(Provider::OpenAi, "m", "k", "")).unwrap();

        let mode = fs::metadata(dir.0.join(FILE)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(!dir.0.join("settings.json.tmp").exists());
    }

    #[test]
    fn sends_no_key_to_the_window() {
        let dir = Dir::new("view");
        let store = Store::load(&dir.0);
        let saved = store
            .save(input(Provider::Claude, "m", "very-secret-key", ""))
            .unwrap();

        for view in [saved, store.view()] {
            let json = serde_json::to_string(&view).unwrap();
            assert!(!json.contains("very-secret-key"));
            assert!(json.contains(r#""hasKey":true"#));
        }
    }

    #[test]
    fn forgets_the_custom_key_when_the_address_changes() {
        let dir = Dir::new("address");
        let store = Store::load(&dir.0);
        let first = "https://one.example/v1";
        store.save(input(Provider::Custom, "m", "key-1", first)).unwrap();
        store.save(input(Provider::OpenAi, "m", "key-o", "")).unwrap();

        // The same address written differently is not a change.
        let same = " https://ONE.example:443/v1/ ";
        store.save(input(Provider::Custom, "m", "", same)).unwrap();
        assert_eq!(key(&store, Provider::Custom).as_deref(), Some("key-1"));

        let second = "https://two.example/v1";
        store.save(input(Provider::Custom, "m", "", second)).unwrap();
        assert_eq!(key(&store, Provider::Custom), None);
        assert_eq!(key(&store, Provider::OpenAi).as_deref(), Some("key-o"));

        // A key typed along with a new address belongs to that address.
        store.save(input(Provider::Custom, "m", "key-2", first)).unwrap();
        assert_eq!(key(&store, Provider::Custom).as_deref(), Some("key-2"));
    }

    #[test]
    fn requires_https_except_on_this_computer() {
        for address in [
            "https://example.com/v1",
            "http://localhost:11434/v1",
            "http://127.0.0.1:8080",
            "http://[::1]:8080/v1",
        ] {
            assert!(check_address(address).is_ok(), "{address}");
        }
        for address in [
            "http://example.com/v1",
            "http://localhost.example.com",
            "http://127.0.0.1.example.com",
            "http://localhost@example.com",
            "http://192.168.1.5:11434/v1",
            "ftp://localhost",
            "localhost:11434/v1",
            "https://user:pass@example.com",
            "https://example.com/v1?key=1",
            "",
        ] {
            assert!(check_address(address).is_err(), "{address}");
        }
    }

    #[test]
    fn a_refused_save_changes_nothing() {
        let dir = Dir::new("refused");
        let store = Store::load(&dir.0);
        let bad = input(Provider::Custom, "m", "k", "http://example.com");
        assert!(store.save(bad).is_err());
        assert!(store.settings.lock().unwrap().provider == Provider::Claude);
        assert!(!dir.0.join(FILE).exists());
    }

    #[test]
    fn moves_a_damaged_file_aside() {
        let dir = Dir::new("damaged");
        fs::create_dir_all(&dir.0).unwrap();
        fs::write(dir.0.join(FILE), "not json").unwrap();

        let store = Store::load(&dir.0);
        assert!(store.view().warning.is_some());
        let aside = fs::read_to_string(dir.0.join("settings.json.damaged")).unwrap();
        assert_eq!(aside, "not json");
    }

    #[test]
    fn leaves_a_file_that_it_cannot_read() {
        let dir = Dir::new("unreadable");
        // Reading a folder fails, even for root.
        fs::create_dir_all(dir.0.join(FILE)).unwrap();
        let store = Store::load(&dir.0);
        let reason = store.view().warning.unwrap();
        assert!(reason.starts_with("Can't read the settings file"), "{reason}");
        assert_eq!(store.target().err().unwrap(), reason);
        let save = store.save(input(Provider::Claude, "m", "k", ""));
        assert_eq!(save.unwrap_err(), reason);
        assert_eq!(store.remove_key(Provider::Claude).unwrap_err(), reason);
        assert!(dir.0.join(FILE).is_dir());
    }

    #[test]
    fn removing_a_key_also_deletes_the_damaged_copy() {
        let dir = Dir::new("damaged-copy");
        fs::create_dir_all(&dir.0).unwrap();
        fs::write(dir.0.join(FILE), "{ sk-old").unwrap();
        let store = Store::load(&dir.0);
        let damaged = dir.0.join("settings.json.damaged");
        assert!(store.view().warning.unwrap().contains("may contain API keys"));
        store.save(input(Provider::Claude, "m", "k", "")).unwrap();
        assert!(damaged.exists(), "saving keeps the copy");
        let view = store.remove_key(Provider::Claude).unwrap();
        assert!(!damaged.exists());
        assert!(view.warning.is_none());
    }

    #[test]
    fn says_when_a_running_request_should_stop() {
        let dir = Dir::new("stop");
        let store = Store::load(&dir.0);
        store.save(input(Provider::Claude, "m", "k", "")).unwrap();
        let target = store.target().unwrap();
        let sent = Sent {
            provider: target.provider,
            address: target.address,
            with_key: true,
        };
        assert_eq!(store.stop_reason(&sent), None);
        store.save(input(Provider::Claude, "other", "k2", "")).unwrap();
        assert_eq!(store.stop_reason(&sent), None);
        store.remove_key(Provider::OpenAi).unwrap();
        assert_eq!(store.stop_reason(&sent), None);
        store.remove_key(Provider::Claude).unwrap();
        assert!(store.stop_reason(&sent).unwrap().contains("key was removed"));
        store.save(input(Provider::OpenAi, "m", "k", "")).unwrap();
        assert!(store.stop_reason(&sent).unwrap().contains("provider was changed"));
    }

    #[test]
    fn refuses_a_key_with_characters_that_are_not_allowed() {
        let dir = Dir::new("characters");
        let store = Store::load(&dir.0);
        for key in ["sk-one\ntwo", "sk-one two", "sk-\u{e9}", "sk-\u{200b}x"] {
            store.save(input(Provider::Claude, "m", key, "")).unwrap();
            let asking = store.target().err().unwrap();
            let listing = store.connection(Provider::Claude).unwrap_err();
            assert!(asking.contains("characters that aren't allowed"), "{asking}");
            assert_eq!(asking, listing);
            assert!(!asking.contains("sk-"));
        }
    }
}
