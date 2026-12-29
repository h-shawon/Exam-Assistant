import type { ClientMessage, ConnectionStatus, Page, ServerMessage } from "./messages";

/** Must match `PORT` in desktop/src-tauri/src/bridge.rs. */
const PORT = 17893;
const REPLY_TIMEOUT_MS = 5_000;
// Chrome stops an idle service worker after 30 seconds. Socket traffic resets that.
const PING_INTERVAL_MS = 20_000;

let socket: WebSocket | null = null;
let connecting: Promise<ConnectionStatus> | null = null;
let nextId = 1;
const waiting = new Map<number, () => void>();

/** Connects if needed. Calls made while an attempt is running share its result. */
export function connect(): Promise<ConnectionStatus> {
  if (socket) return Promise.resolve("connected");
  connecting ??= open().finally(() => (connecting = null));
  return connecting;
}

export async function pair(code: string): Promise<ConnectionStatus> {
  await connecting;
  socket?.close();
  socket = null;
  await chrome.storage.local.set({ code });
  return connect();
}

/** Resolves once the desktop app confirms that it has the page. */
export function sendPage(page: Page): Promise<void> {
  return new Promise((resolve, reject) => {
    if (!socket) return reject(new Error("The desktop app is not connected."));
    const id = nextId++;
    const timer = setTimeout(() => {
      waiting.delete(id);
      reject(new Error("The desktop app did not answer."));
    }, REPLY_TIMEOUT_MS);
    waiting.set(id, () => {
      clearTimeout(timer);
      waiting.delete(id);
      resolve();
    });
    send(socket, { type: "page", id, page });
  });
}

async function open(): Promise<ConnectionStatus> {
  const { code } = await chrome.storage.local.get<{ code?: string }>("code");
  if (!code) return "not-paired";

  return new Promise((resolve) => {
    const candidate = new WebSocket(`ws://127.0.0.1:${PORT}`);
    const timeout = setTimeout(() => candidate.close(), REPLY_TIMEOUT_MS);
    let ping: ReturnType<typeof setInterval> | undefined;

    candidate.onopen = () => send(candidate, { type: "hello", code });
    candidate.onmessage = (event) => {
      const message: ServerMessage = JSON.parse(event.data);
      if (message.type === "welcome") {
        clearTimeout(timeout);
        socket = candidate;
        ping = setInterval(() => send(candidate, { type: "ping" }), PING_INTERVAL_MS);
        resolve("connected");
      } else if (message.type === "wrong-code") {
        resolve("wrong-code");
      } else if (message.type === "received") {
        waiting.get(message.id)?.();
      }
    };
    // A failed connection fires this too, so it covers every way to end.
    candidate.onclose = () => {
      clearTimeout(timeout);
      clearInterval(ping);
      if (socket === candidate) socket = null;
      resolve("app-not-running");
    };
  });
}

function send(target: WebSocket, message: ClientMessage) {
  target.send(JSON.stringify(message));
}
