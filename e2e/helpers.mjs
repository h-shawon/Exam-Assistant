import { spawn } from "node:child_process";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { chromium } from "playwright-core";

const root = resolve(import.meta.dirname, "..");
const extension = join(root, "extension/dist");
const binary = process.env.APP_BINARY ?? join(root, "desktop/src-tauri/target/debug/exam-assistant");

export async function until(check, what, timeoutMs = 15_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const value = await check().catch(() => undefined);
    if (value) return value;
    await new Promise((done) => setTimeout(done, 100));
  }
  throw new Error(`Timed out waiting for ${what}`);
}

/** Starts the real desktop app with its data in `dataDir`. */
export async function startApp(dataDir) {
  const app = spawn(binary, { env: { ...process.env, XDG_DATA_HOME: dataDir }, stdio: "ignore" });
  const exited = new Promise((done) => app.once("exit", done));
  const codeFile = join(dataDir, "io.examassistant.desktop/pairing-code");
  const code = await until(() => readFile(codeFile, "utf8"), "the pairing code");
  return {
    code,
    running: () => app.exitCode === null && app.signalCode === null,
    stop: async () => {
      app.kill();
      await exited;
    },
  };
}

/** Starts Chromium with the built extension. Branded Chrome ignores --load-extension. */
export async function startBrowser(extraArgs = [], options = {}) {
  const profile = await mkdtemp(join(tmpdir(), "e2e-profile-"));
  const context = await chromium.launchPersistentContext(profile, {
    channel: process.env.CHROMIUM_PATH ? undefined : "chromium",
    executablePath: process.env.CHROMIUM_PATH,
    headless: options.headless ?? true,
    args: [
      "--remote-debugging-port=0",
      "--enable-unsafe-extension-debugging", // Allows Extensions.triggerAction.
      `--disable-extensions-except=${extension}`,
      `--load-extension=${extension}`,
      ...extraArgs,
    ],
  });
  const worker = context.serviceWorkers()[0] ?? (await context.waitForEvent("serviceworker"));
  const [port] = (await readFile(join(profile, "DevToolsActivePort"), "utf8")).split("\n");
  return {
    context,
    openPopup: (page) => openPopup(worker, port, page),
    stop: async () => {
      await context.close();
      await rm(profile, { recursive: true, force: true });
    },
  };
}

/** Connects to a DevTools target and returns a function that sends it commands. */
async function devtools(url) {
  const socket = new WebSocket(url);
  await new Promise((done, fail) => {
    socket.onopen = done;
    socket.onerror = fail;
  });
  const waiting = new Map();
  socket.onmessage = (event) => {
    const { id, result, error } = JSON.parse(event.data);
    waiting.get(id)?.(error ? Promise.reject(new Error(error.message)) : result);
  };
  let nextId = 1;
  return (method, params) => {
    const id = nextId++;
    const answered = new Promise((done) => waiting.set(id, done));
    socket.send(JSON.stringify({ id, method, params }));
    return answered;
  };
}

// Playwright doesn't expose extension popups as pages, so this uses the DevTools
// protocol. triggerAction acts like a click on the toolbar button, which grants
// the activeTab permission. chrome.action.openPopup() does not grant it.
async function openPopup(worker, port, page) {
  const get = async (path) => (await fetch(`http://127.0.0.1:${port}${path}`)).json();
  const browser = await devtools((await get("/json/version")).webSocketDebuggerUrl);
  const { targetInfos } = await browser("Target.getTargets", { filter: [{ type: "tab" }] });
  await browser("Extensions.triggerAction", {
    id: new URL(worker.url()).host,
    targetId: targetInfos.find((t) => t.url === page.url()).targetId,
  });

  const target = await until(
    async () => (await get("/json/list")).find((t) => t.url.endsWith("/popup.html")),
    "the popup",
  );
  const popup = await devtools(target.webSocketDebuggerUrl);
  const evaluate = async (expression) => {
    const params = {
      expression,
      returnByValue: true,
      awaitPromise: true,
      userGesture: true,
    };
    return (await popup("Runtime.evaluate", params)).result.value;
  };

  const waitForText = async (text) => {
    let shown;
    try {
      await until(async () => {
        shown = await evaluate("document.body.innerText");
        return shown.includes(text);
      }, "the text");
    } catch {
      throw new Error(`The popup never showed "${text}". It shows: ${shown}`);
    }
  };

  return {
    waitForText,
    evaluate,
    click: (selector) =>
      evaluate(`document.querySelector(${JSON.stringify(selector)}).click()`),
    pair: (code) =>
      evaluate(`document.querySelector("#code").value = ${JSON.stringify(code)};
        document.querySelector("#pair").requestSubmit()`),
    send: () => evaluate(`document.querySelector("#send").click()`),
    // The popup shows only the title, so this asks the worker what it sent.
    sendForResponse: () => evaluate(`chrome.runtime.sendMessage({ type: "send-page" })`),
  };
}
