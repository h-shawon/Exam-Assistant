import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import Settings, { type SettingsView } from "./Settings";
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

type Answered = AssistantState & { status: "answered" };

// The model's text and the page's are rendered as text, never as HTML.
function Questions({ state }: { state: Answered }) {
  return (
    <ol className="questions">
      {state.questions.map((item, index) => (
        <li key={index}>
          <p className="question">{item.question}</p>
          <p className="answer">
            <span className="label">Answer</span>
            {item.answer}
          </p>
          <p>{item.explanation}</p>
        </li>
      ))}
    </ol>
  );
}

/** Stands in the main window for a list that is shown in the results window. */
function LongList({ state }: { state: Answered }) {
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
        <Questions state={state} />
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

/** The latest page and what became of it. */
function AssistantView({ state, inMain }: { state: AssistantState; inMain?: boolean }) {
  if (state.status === "waiting") {
    return (
      <p role="status">
        To send a page, open it in your browser, click the Hybrid App extension and choose “Answer
        the question on this page”.
      </p>
    );
  }

  let body: ReactNode;
  if (state.status === "thinking") {
    body = <Thinking key={state.since} since={state.since} />;
  } else if (state.status === "failed") {
    body = (
      <>
        <p role="alert">{state.message}</p>
        <button type="button" onClick={() => invoke("retry_request")}>
          Try again
        </button>
      </>
    );
  } else if (state.questions.length === 0) {
    body = <p role="status">No question found on this page.</p>;
  } else {
    body = (
      <>
        <p className="hint">AI answers can be wrong. Check them before you rely on them.</p>
        {inMain && state.questions.length > MAX_IN_MAIN_WINDOW ? (
          <LongList state={state} />
        ) : (
          <Questions state={state} />
        )}
      </>
    );
  }

  return (
    <article>
      <h2>{state.page?.title || "Untitled page"}</h2>
      {/* Not a link: following it would replace the app's window. */}
      {state.status === "answered" && <p className="hint">{state.page?.url}</p>}
      {body}
    </article>
  );
}

function ResultsWindow() {
  const assistant = useBackend<AssistantState>("assistant_state", "assistant-changed");
  if (!assistant) return null;

  return (
    <main>
      <h1>Results</h1>
      <AssistantView state={assistant} />
    </main>
  );
}

function MainWindow() {
  const bridge = useBackend<BridgeState>("bridge_state", "bridge-changed");
  const assistant = useBackend<AssistantState>("assistant_state", "assistant-changed");
  const [setupOpen, setSetupOpen] = useState(false);
  const wasReady = useRef<boolean | null>(null);

  // Closes the section when a provider and model become saved, and opens it
  // while they are missing. Otherwise it stays as the user left it.
  const onSettings = useCallback((view: SettingsView) => {
    const ready = !!view.providers.find((p) => p.id === view.provider)?.model;
    if (ready !== wasReady.current) setSetupOpen(!ready);
    wasReady.current = ready;
  }, []);

  if (!bridge || !assistant) return null;
  const connection = bridge.connections > 0 ? "Extension connected" : "Extension not connected";

  return (
    <main>
      <h1>Hybrid App</h1>
      {bridge.error && <p role="alert">{bridge.error}</p>}
      <AssistantView state={assistant} inMain />
      <details open={setupOpen} onToggle={(e) => setSetupOpen(e.currentTarget.open)}>
        <summary>
          Settings and pairing <span className="hint">· {connection}</span>
        </summary>
        <dl>
          <dt>Pairing code</dt>
          <dd>
            <code>{bridge.pairingCode}</code>
            <br />
            Paste this into the extension once to pair it.
          </dd>
        </dl>
        <Settings onView={onSettings} />
      </details>
    </main>
  );
}

export default function App() {
  return getCurrentWindow().label === "results" ? <ResultsWindow /> : <MainWindow />;
}
