import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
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
type AssistantState = {
  page: { title: string; url: string; text: string } | null;
  read: { cutOff: boolean } | null;
  picture: Picture | null;
  ask: { id: number; source: "desktop" | "browser" } | null;
  notice: string | null;
} & (
  | { status: "waiting" }
  | { status: "thinking"; since: number }
  | { status: "answered"; questions: { question: string; answer: string; explanation: string }[] }
  | { status: "failed"; message: string }
);

interface Picture {
  id: number;
  to: { provider: string; address: string; model: string } | null;
  problem: string | null;
  sending: boolean;
}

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

/** Saves the answers. Rust takes their text from its own state. */
function Export() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = (command: string) => {
    setBusy(true);
    setError(null);
    invoke(command)
      .catch((reason) => setError(String(reason)))
      .finally(() => setBusy(false));
  };

  return (
    <div className="export">
      <div className="buttons">
        <button type="button" disabled={busy} onClick={() => run("export_markdown")}>
          Export as Markdown
        </button>
        <button type="button" disabled={busy} onClick={() => run("print_results")}>
          Export as PDF
        </button>
      </div>
      {error && <p role="alert">{error}</p>}
    </div>
  );
}

/** The extension wants a capture. Nothing is captured until Allow. */
function Approval({ ask }: { ask: NonNullable<AssistantState["ask"]> }) {
  const decide = (allowed: boolean) => invoke("decide_capture", { id: ask.id, allowed });
  return (
    <section className="review">
      <p role="alert">
        {ask.source === "desktop"
          ? "The browser extension asks to capture your screen. This window is hidden while it does."
          : "The browser extension asks to capture what you choose in the browser."}{" "}
        Nothing is uploaded until you press Send.
      </p>
      <div className="buttons">
        <button type="button" onClick={() => decide(true)}>
          Allow
        </button>
        <button type="button" onClick={() => decide(false)}>
          Deny
        </button>
      </div>
    </section>
  );
}

/** A picture that is only in memory, waiting for Send or Discard. */
function Preview({ picture }: { picture: Picture }) {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    setUrl(null);
    invoke<string | null>("capture_image", { id: picture.id }).then(
      (next) => current && setUrl(next),
    );
    return () => {
      current = false;
    };
  }, [picture.id]);
  const { id, to, problem, sending } = picture;

  return (
    <section className="review">
      <h2>{sending ? "Sending this picture" : "Send this picture?"}</h2>
      {url && <img src={url} alt="The captured picture" />}
      {to && (
        <p>
          To <strong>{to.provider}</strong> ({to.address}), model {to.model}.
        </p>
      )}
      {problem && <p role="alert">{problem}</p>}
      {!sending && (
        <div className="buttons">
          {/* Not before the picture is on the screen. */}
          <button
            type="button"
            disabled={!url || !to}
            onClick={() => invoke("send_capture", { id })}
          >
            Send
          </button>
          <button type="button" onClick={() => invoke("discard_capture", { id })}>
            Discard
          </button>
        </div>
      )}
    </section>
  );
}

/** Captures the screen into memory, to be looked at before it is sent. */
function Capture() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = () => {
    setBusy(true);
    setError(null);
    invoke("capture_screen")
      .catch((reason) => setError(String(reason)))
      .finally(() => setBusy(false));
  };

  return (
    <div className="capture">
      <button type="button" disabled={busy} onClick={run}>
        Capture screen
      </button>
      {error && <p role="alert">{error}</p>}
    </div>
  );
}

/** For the screenshots that earlier versions saved. Shown only if there are any. */
function SavedCaptures() {
  const [count, setCount] = useState(0);
  const [confirming, setConfirming] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(
    () => invoke<number>("saved_captures").then(setCount, (reason) => setError(String(reason))),
    [],
  );
  useEffect(() => {
    load();
  }, [load]);
  const remove = () => {
    setConfirming(false);
    setError(null);
    invoke("delete_captures")
      .catch((reason) => setError(String(reason)))
      .finally(load);
  };

  if (!count && !error) return null;
  return (
    <div className="capture">
      {confirming ? (
        <>
          <p>
            Delete {count} saved {count === 1 ? "screenshot" : "screenshots"}? This can't be
            undone.
          </p>
          <div className="buttons">
            <button type="button" onClick={remove}>
              Delete
            </button>
            <button type="button" onClick={() => setConfirming(false)}>
              Keep
            </button>
          </div>
        </>
      ) : (
        <button type="button" onClick={() => setConfirming(true)}>
          Delete saved captures ({count})
        </button>
      )}
      {error && <p role="alert">{error}</p>}
    </div>
  );
}

/** What was read from a picture, so that a wrong reading can be noticed. */
function ReadText({ text, cutOff }: { text: string; cutOff: boolean }) {
  return (
    <>
      {cutOff && (
        <p role="alert">
          The text was cut off: the model ran out of room. Questions may be missing or incomplete.
        </p>
      )}
      <details className="read" open>
        <summary>Text read from the picture</summary>
        <pre>{text}</pre>
      </details>
    </>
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
      <div className="screen-only">
        <p role="status">{state.questions.length} questions, shown in the results window.</p>
        <button type="button" onClick={open}>
          Show results
        </button>
      </div>
      {/* So that a PDF made from the main window has the answers too. */}
      <div className="print-only">
        <Questions state={state} />
      </div>
    </>
  );
}

/** The latest page and what became of it. */
function AssistantView({ state, inMain }: { state: AssistantState; inMain?: boolean }) {
  if (state.status === "waiting") {
    // A picture or a question above says what to do.
    if (state.picture || state.ask) return null;
    return (
      <p role="status">
        To send a page, open it in your browser, click the Exam Assistant extension and choose “Answer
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
        {/* Above the answers, so that a long list doesn't hide it. */}
        <Export />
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
      {state.read && <ReadText text={state.page?.text ?? ""} cutOff={state.read.cutOff} />}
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

  // Closes the section when the saved provider and model start to work, and
  // opens it when they don't. Otherwise it stays as the user left it.
  const onReady = useCallback((ready: boolean) => {
    if (ready !== wasReady.current) setSetupOpen(!ready);
    wasReady.current = ready;
  }, []);

  if (!bridge || !assistant) return null;
  const connection = bridge.connections > 0 ? "Extension connected" : "Extension not connected";

  return (
    <main>
      <h1>Exam Assistant</h1>
      {bridge.error && <p role="alert">{bridge.error}</p>}
      {assistant.ask && <Approval ask={assistant.ask} />}
      {assistant.picture && <Preview picture={assistant.picture} />}
      {assistant.notice && <p role="alert">{assistant.notice}</p>}
      <AssistantView state={assistant} inMain />
      <Capture />
      <SavedCaptures />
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
        <Settings onReady={onReady} />
      </details>
    </main>
  );
}

export default function App() {
  return getCurrentWindow().label === "results" ? <ResultsWindow /> : <MainWindow />;
}
