import { useEffect, useState, type FormEvent } from "react";
import { invoke } from "@tauri-apps/api/core";

// Mirrors SettingsView in src-tauri/src/settings.rs. It never holds a key.
interface ProviderView {
  id: string;
  name: string;
  address: string | null;
  model: string;
  hasKey: boolean;
}

interface SettingsView {
  provider: string;
  providers: ProviderView[];
  customAddress: string;
  warning: string | null;
}

export default function Settings() {
  const [view, setView] = useState<SettingsView | null>(null);
  const [provider, setProvider] = useState("");
  const [model, setModel] = useState("");
  const [key, setKey] = useState("");
  const [address, setAddress] = useState("");
  const [message, setMessage] = useState<{ error: boolean; text: string } | null>(null);
  const [saving, setSaving] = useState(false);

  /** Fills the form with what is saved. */
  function show(next: SettingsView) {
    setView(next);
    setProvider(next.provider);
    setModel(next.providers.find((p) => p.id === next.provider)?.model ?? "");
    setKey("");
    setAddress(next.customAddress);
  }

  useEffect(() => {
    invoke<SettingsView>("get_settings").then(show, (error) =>
      setMessage({ error: true, text: String(error) }),
    );
  }, []);

  if (!view) return message && <p role="alert">{message.text}</p>;

  const selected = view.providers.find((p) => p.id === provider)!;
  const custom = selected.address === null;

  function choose(id: string) {
    setProvider(id);
    setModel(view!.providers.find((p) => p.id === id)?.model ?? "");
    setKey("");
    setMessage(null);
  }

  async function save(event: FormEvent) {
    event.preventDefault();
    setSaving(true);
    setMessage(null);
    try {
      const input = { provider, model, key, customAddress: address };
      show(await invoke<SettingsView>("save_settings", { input }));
      setMessage({ error: false, text: "Saved." });
    } catch (error) {
      setMessage({ error: true, text: String(error) });
    } finally {
      setSaving(false);
    }
  }

  async function removeKey() {
    setSaving(true);
    setMessage(null);
    try {
      // Only the saved state changes, so unsaved edits stay in the form.
      setView(await invoke<SettingsView>("remove_key", { provider }));
      setKey("");
      setMessage({ error: false, text: `Removed the ${selected.name} key.` });
    } catch (error) {
      setMessage({ error: true, text: String(error) });
    } finally {
      setSaving(false);
    }
  }

  let keyHint = selected.hasKey ? "A key is saved. Leave empty to keep it." : "No key is saved.";
  if (custom) {
    keyHint += " The key is optional. Changing the address forgets the saved key.";
  }

  return (
    <section aria-labelledby="settings-heading">
      <h2 id="settings-heading">Settings</h2>
      {view.warning && <p role="alert">{view.warning}</p>}
      <form onSubmit={save}>
        <label>
          Provider
          <select value={provider} disabled={saving} onChange={(e) => choose(e.target.value)}>
            {view.providers.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
          </select>
        </label>
        {custom ? (
          <label>
            Address
            <input
              value={address}
              onChange={(e) => setAddress(e.target.value)}
              placeholder="http://localhost:11434/v1"
              autoComplete="off"
              spellCheck={false}
              required
            />
          </label>
        ) : (
          <p className="hint">{selected.address}</p>
        )}
        <label>
          Model
          <input
            value={model}
            onChange={(e) => setModel(e.target.value)}
            autoComplete="off"
            spellCheck={false}
          />
        </label>
        <label>
          API key
          <input
            type="password"
            value={key}
            onChange={(e) => setKey(e.target.value)}
            autoComplete="off"
            aria-describedby="key-hint"
          />
        </label>
        <p className="hint" id="key-hint">
          {keyHint}
        </p>
        <div className="buttons">
          <button disabled={saving}>Save</button>
          {selected.hasKey && (
            <button type="button" disabled={saving} onClick={removeKey}>
              Remove key
            </button>
          )}
        </div>
        {message && <p role={message.error ? "alert" : "status"}>{message.text}</p>}
      </form>
    </section>
  );
}
