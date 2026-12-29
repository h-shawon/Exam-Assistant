import { connect, pair, sendPage } from "./connection";
import type { Page, PopupRequest, PopupResponse } from "./messages";

const RECONNECT_ALARM = "reconnect";

async function readActiveTab(): Promise<Page> {
  const [tab] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
  if (tab?.id === undefined) throw new Error("There is no active tab.");

  // Fails on the browser's own pages and the extension store, which block scripts.
  const target = { tabId: tab.id };
  await chrome.scripting.executeScript({ target, files: ["content.js"] });
  const [injection] = await chrome.scripting.executeScript({
    target,
    func: () => globalThis.hybridAppReadPage?.(),
  });
  if (!injection?.result) throw new Error("The page did not answer.");
  return injection.result;
}

async function handle(request: PopupRequest): Promise<PopupResponse> {
  switch (request.type) {
    case "get-status":
      return { ok: true, status: await connect() };
    case "pair":
      return { ok: true, status: await pair(request.code) };
    case "send-page": {
      const status = await connect();
      if (status !== "connected") return { ok: true, status };
      const page = await readActiveTab();
      await sendPage(page);
      return { ok: true, status, page };
    }
  }
}

chrome.runtime.onMessage.addListener((request: PopupRequest, _sender, sendResponse) => {
  handle(request)
    .catch((error): PopupResponse => ({
      ok: false,
      error: error instanceof Error ? error.message : String(error),
    }))
    .then(sendResponse);
  return true; // Keeps the channel open for the async response.
});

// Reconnects after the desktop app restarts or the browser stops this worker.
chrome.alarms.create(RECONNECT_ALARM, { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name === RECONNECT_ALARM) void connect();
});
void connect();
