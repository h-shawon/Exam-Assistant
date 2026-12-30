/** What the content script reads from the page it runs in. */
export interface Page {
  title: string;
  url: string;
  text: string;
}

export type ConnectionStatus = "not-paired" | "wrong-code" | "app-not-running" | "connected";

/** Popup to background. */
export type PopupRequest =
  | { type: "get-status" }
  | { type: "pair"; code: string }
  | { type: "send-page" }
  | { type: "capture-desktop" }
  | { type: "ask-capture" }
  | { type: "ocr-image"; image: string };

/** Background to popup. */
export type PopupResponse =
  | { ok: true; status: ConnectionStatus; page?: Page; asked?: boolean }
  | { ok: false; error: string };

// The two types below mirror ClientMessage and ServerMessage in
// desktop/src-tauri/src/bridge.rs.
export type ClientMessage =
  | { type: "hello"; code: string }
  | { type: "ping" }
  | { type: "page"; id: number; page: Page }
  | { type: "capture"; id: number }
  | { type: "ask-capture"; id: number }
  | { type: "ocr"; id: number; image: string };

export type ServerMessage =
  | { type: "welcome" }
  | { type: "wrong-code" }
  | { type: "pong" }
  | { type: "received"; id: number }
  | { type: "allowed"; id: number }
  | { type: "capture-failed"; id: number; message: string }
  | { type: "image-failed"; id: number; message: string };
