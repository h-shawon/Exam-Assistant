import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import Settings from "./Settings";
import "./App.css";

// Mirrors BridgeState in src-tauri/src/bridge.rs.
interface BridgeState {
  pairingCode: string;
  connections: number;
  lastPage: { title: string; url: string; text: string } | null;
  error: string | null;
}

function useBridge() {
  const [state, setState] = useState<BridgeState | null>(null);

  useEffect(() => {
    let active = true;
    const update = (next: BridgeState) => active && setState(next);
    // Listen first, then read, so that no change is missed in between.
    const listening = listen<BridgeState>("bridge-changed", (event) => update(event.payload));
    listening.then(() => invoke<BridgeState>("bridge_state")).then(update);
    return () => {
      active = false;
      listening.then((stop) => stop());
    };
  }, []);

  return state;
}

export default function App() {
  const bridge = useBridge();
  if (!bridge) return null;

  return (
    <main>
      <h1>Hybrid App</h1>
      {bridge.error && <p role="alert">{bridge.error}</p>}
      <dl>
        <dt>Browser extension</dt>
        <dd role="status">{bridge.connections > 0 ? "Connected" : "Not connected"}</dd>
        <dt>Pairing code</dt>
        <dd>
          <code>{bridge.pairingCode}</code>
          <br />
          Paste this into the extension once to pair it.
        </dd>
        <dt>Last page received</dt>
        <dd>
          {bridge.lastPage ? (
            <>
              {bridge.lastPage.title}
              <br />
              {bridge.lastPage.url}
              <br />
              <div className="page-text">{bridge.lastPage.text}</div>
            </>
          ) : (
            "None yet"
          )}
        </dd>
      </dl>
      <Settings />
    </main>
  );
}
