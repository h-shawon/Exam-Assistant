import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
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
  | { status: "thinking"; since: number }
  | { status: "answered"; questions: { question: string; answer: string; explanation: string }[] }
  | { status: "failed"; message: string }
);

/** A list longer than this opens in its own window. */
const MAX_IN_MAIN_WINDOW = 3;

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

function Thinking({ since }: { since: number }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 500);
    return () => clearInterval(timer);
  }, []);

  return (
    <>
      <p role="status">Working on the answer…</p>
      {/* Outside the status, so that screen readers don't announce every second. */}
      <p>{Math.max(0, Math.floor((now - since) / 1000))} s</p>
      <button type="button" onClick={() => invoke("cancel_request")}>
        Cancel
      </button>
    </>
  );
}

function Result({ state }: { state: AssistantState }) {
  if (state.status === "waiting") return <p>Send a page with the browser extension.</p>;
  if (state.status === "thinking") return <Thinking key={state.since} since={state.since} />;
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

/** Stands in the main window for a list that is shown in the results window. */
function LongResult({ state }: { state: AssistantState & { status: "answered" } }) {
  const [error, setError] = useState<string | null>(null);
  const open = () => invoke("show_results").then(() => setError(null), setError);
  // Once for each new answer.
  useEffect(() => {
    open();
  }, [state]);

  // If the window can't be opened, the answers are still shown here.
  if (error) {
    return (
      <>
        <p role="alert">{error}</p>
        <Result state={state} />
      </>
    );
  }
  return (
    <>
      <p role="status">{state.questions.length} questions, shown in the results window.</p>
      <button type="button" onClick={open}>
        Show results
      </button>
    </>
  );
}

function ResultsWindow() {
  const assistant = useBackend<AssistantState>("assistant_state", "assistant-changed");
  if (!assistant) return null;

  return (
    <main>
      <h1>{assistant.page?.title || "Results"}</h1>
      <Result state={assistant} />
    </main>
  );
}

function MainWindow() {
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
        {assistant.status === "answered" && assistant.questions.length > MAX_IN_MAIN_WINDOW ? (
          <LongResult state={assistant} />
        ) : (
          <Result state={assistant} />
        )}
      </section>
      <Settings />
    </main>
  );
}

export default function App() {
  return getCurrentWindow().label === "results" ? <ResultsWindow /> : <MainWindow />;
}
