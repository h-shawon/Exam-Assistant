/** What the content script reads from the page it runs in. */
export interface Page {
  title: string;
  url: string;
  elementCount: number;
}

export type ConnectionStatus = "not-paired" | "wrong-code" | "app-not-running" | "connected";

/** Popup to background. */
export type PopupRequest =
  | { type: "get-status" }
  | { type: "pair"; code: string }
  | { type: "send-page" };

/** Background to popup. */
export type PopupResponse =
  | { ok: true; status: ConnectionStatus; page?: Page }
  | { ok: false; error: string };

// The two types below mirror ClientMessage and ServerMessage in
// desktop/src-tauri/src/bridge.rs.
export type ClientMessage =
  | { type: "hello"; code: string }
  | { type: "ping" }
  | { type: "page"; id: number; page: Page };

export type ServerMessage =
  | { type: "welcome" }
  | { type: "wrong-code" }
  | { type: "pong" }
  | { type: "received"; id: number };
