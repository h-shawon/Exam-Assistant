import type { ConnectionStatus, PopupRequest, PopupResponse } from "./messages";

const status = document.querySelector<HTMLElement>("#status")!;
const pairForm = document.querySelector<HTMLFormElement>("#pair")!;
const code = document.querySelector<HTMLInputElement>("#code")!;
const actions = document.querySelector<HTMLElement>("#actions")!;
const sendButton = document.querySelector<HTMLButtonElement>("#send")!;
const result = document.querySelector<HTMLElement>("#result")!;
const desktopCapture = document.querySelector<HTMLButtonElement>("#capture-desktop")!;
const browserCapture = document.querySelector<HTMLButtonElement>("#capture-browser")!;

const RETRY_MS = 2_000;
const STATUS_TEXT: Record<ConnectionStatus, string> = {
  "not-paired": "Not paired with the desktop app yet.",
  "wrong-code": "The desktop app did not accept that pairing code.",
  "app-not-running": "Can't reach the desktop app. Check that it is open.",
  connected: "Connected to the desktop app.",
};

async function request(message: PopupRequest) {
  const response: PopupResponse = await chrome.runtime.sendMessage(message);
  if (!response.ok) {
    result.textContent = response.error;
    return;
  }
  status.textContent = STATUS_TEXT[response.status];
  pairForm.hidden = response.status !== "not-paired" && response.status !== "wrong-code";
  actions.hidden = response.status !== "connected";
  if (response.status === "app-not-running") {
    setTimeout(() => void request({ type: "get-status" }), RETRY_MS);
  }
  result.textContent = response.asked
    ? "Allow or deny the capture in the desktop window. Nothing is captured yet."
    : response.page
      ? `Sent "${response.page.title}".`
      : "";
}

pairForm.addEventListener("submit", (event) => {
  event.preventDefault();
  void request({ type: "pair", code: code.value.trim() });
});
sendButton.addEventListener("click", () => void request({ type: "send-page" }));
desktopCapture.addEventListener("click", () => void request({ type: "capture-desktop" }));
// The sharing picker needs a normal tab, so open the capture page in one.
browserCapture.addEventListener("click", () => {
  void chrome.tabs.create({ url: chrome.runtime.getURL("capture.html") });
});
void request({ type: "get-status" });
