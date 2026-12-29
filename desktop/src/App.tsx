import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import Settings from "./Settings";
import "./App.css";

// Mirrors BridgeState in src-tauri/src/bridge.rs.
interface BridgeState {
  pairingCode: string;
  connections: number;
  error: string | null;
}

// Mirrors AssistantState in src-tauri/src/assistant.rs.
type AssistantState = { page: { title: string; url: string } | null } & (
  | { status: "waiting" }
  | { status: "thinking" }
  | { status: "answered"; questions: { question: string; answer: string; explanation: string }[] }
  | { status: "failed"; message: string }
);

/** Follows a state that Rust reads with `command` and announces with `event`. */
function useBackend<T>(command: string, event: string) {
  const [state, setState] = useState<T | null>(null);

  useEffect(() => {
    let active = true;
    let changed = false;
    // Listen first, then read, so that no change is missed in between.
    const listening = listen<T>(event, ({ payload }) => {
      changed = true;
      if (active) setState(payload);
    });
    // An event that arrived meanwhile is newer than what was read.
    listening
      .then(() => invoke<T>(command))
      .then((next) => active && !changed && setState(next));
    return () => {
      active = false;
      listening.then((stop) => stop());
    };
  }, [command, event]);

  return state;
}

function Result({ state }: { state: AssistantState }) {
  if (state.status === "waiting") return <p>Send a page with the browser extension.</p>;
  if (state.status === "thinking") return <p role="status">Working on the answer…</p>;
  if (state.status === "failed") return <p role="alert">{state.message}</p>;
  if (state.questions.length === 0) return <p role="status">No question found on this page.</p>;
  // The model's text is rendered as text, never as HTML.
  return (
    <ol>
      {state.questions.map((item, index) => (
        <li key={index} className="answer">
          <p>{item.question}</p>
          <p>
            <strong>{item.answer}</strong>
          </p>
          <p>{item.explanation}</p>
        </li>
      ))}
    </ol>
  );
}

export default function App() {
  const bridge = useBackend<BridgeState>("bridge_state", "bridge-changed");
  const assistant = useBackend<AssistantState>("assistant_state", "assistant-changed");
  if (!bridge || !assistant) return null;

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
      </dl>
      <section aria-labelledby="page-heading">
        <h2 id="page-heading">{assistant.page?.title || "Latest page"}</h2>
        <Result state={assistant} />
      </section>
      <Settings />
    </main>
  );
}
