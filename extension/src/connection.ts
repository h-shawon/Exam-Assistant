import type { ClientMessage, ConnectionStatus, Page, ServerMessage } from "./messages";

/** Must match `PORT` in desktop/src-tauri/src/bridge.rs. */
const PORT = 17893;
const REPLY_TIMEOUT_MS = 5_000;
// A little longer than the app waits for the user to allow a capture.
const APPROVAL_TIMEOUT_MS = 125_000;
// Chrome stops an idle service worker after 30 seconds. Socket traffic resets that.
const PING_INTERVAL_MS = 20_000;

let socket: WebSocket | null = null;
let connecting: Promise<ConnectionStatus> | null = null;
let nextId = 1;

interface Pending {
  resolve: () => void;
  reject: (error: Error) => void;
}

const waiting = new Map<number, Pending>();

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
  return request((id) => ({ type: "page", id, page }));
}

/** Resolves once the desktop app is asking the user to allow a screenshot. */
export function captureScreen(): Promise<void> {
  return request((id) => ({ type: "capture", id }));
}

/** Resolves when the user allows the browser to capture the screen. */
export function askCapture(): Promise<void> {
  return request((id) => ({ type: "ask-capture", id }), APPROVAL_TIMEOUT_MS);
}

/** Hands a picture to the desktop app, which shows it and waits for Send. */
export function sendImage(image: string): Promise<void> {
  return request((id) => ({ type: "ocr", id, image }));
}

function request(
  message: (id: number) => ClientMessage,
  timeoutMs = REPLY_TIMEOUT_MS,
): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    if (!socket) return reject(new Error("The desktop app is not connected."));
    const id = nextId++;
    const timer = setTimeout(() => {
      waiting.delete(id);
      reject(new Error("The desktop app did not answer."));
    }, timeoutMs);
    waiting.set(id, {
      resolve: () => {
        clearTimeout(timer);
        waiting.delete(id);
        resolve();
      },
      reject: (error) => {
        clearTimeout(timer);
        waiting.delete(id);
        reject(error);
      },
    });
    send(socket, message(id));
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
      } else if (message.type === "received" || message.type === "allowed") {
        waiting.get(message.id)?.resolve();
      } else if (message.type === "capture-failed") {
        waiting.get(message.id)?.reject(new Error(message.message));
      } else if (message.type === "image-failed") {
        waiting.get(message.id)?.reject(new Error(message.message));
      }
    };
    // A failed connection fires this too, so it covers every way to end.
    candidate.onclose = () => {
      clearTimeout(timeout);
      clearInterval(ping);
      if (socket === candidate) socket = null;
      for (const pending of waiting.values()) {
        pending.reject(new Error("The desktop app is not connected."));
      }
      waiting.clear();
      resolve("app-not-running");
    };
  });
}

function send(target: WebSocket, message: ClientMessage) {
  target.send(JSON.stringify(message));
}
