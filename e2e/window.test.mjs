// The window's own behaviour, with the Rust side faked. It needs desktop/dist,
// which the app build makes.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { join, resolve } from "node:path";
import { after, before, test } from "node:test";
import { chromium } from "playwright-core";

const dist = resolve(import.meta.dirname, "../desktop/dist");
const TYPES = { js: "text/javascript", css: "text/css", html: "text/html" };
let server, browser;

before(async () => {
  server = createServer(async (req, res) => {
    const path = req.url === "/" ? "/index.html" : req.url;
    res.setHeader("content-type", TYPES[path.split(".").pop()] ?? "text/plain");
    res.end(await readFile(join(dist, path)).catch(() => ""));
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  browser = await chromium.launch({
    channel: process.env.CHROMIUM_PATH ? undefined : "chromium",
    executablePath: process.env.CHROMIUM_PATH,
  });
});

after(async () => {
  await browser.close();
  server.close();
});

/** Opens the main window. The test answers each request for the model list. */
async function openWindow({ model = "", warning = null, questions = 0, extra = {} } = {}) {
  const page = await browser.newPage();
  await page.addInitScript(
    (saved) => {
      const callbacks = [];
      const view = (model) => ({
        provider: "claude",
        customAddress: "",
        warning: saved.warning,
        providers: [{ id: "claude", name: "Claude", address: "x", model, hasKey: true }],
      });
      window.lists = [];
      window.calls = [];
      window.args = {};
      const answered = {
        page: { title: "Quiz", url: "https://example.com/quiz" },
        status: "answered",
        questions: Array.from({ length: saved.questions }, (_, i) => ({
          question: `Question number ${i + 1}?`,
          answer: "Yes",
          explanation: "Because.",
        })),
      };
      window.__TAURI_INTERNALS__ = {
        metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
        transformCallback: (callback) => callbacks.push(callback) - 1,
        invoke: async (command, args) => {
          if (command === "plugin:event|listen") return 1;
          if (command === "bridge_state") return { pairingCode: "c", connections: 0, error: null };
          window.calls.push(command);
          window.args[command] = args;
          if (command === "assistant_state") {
            const state = saved.questions ? answered : { page: null, status: "waiting" };
            return { read: null, picture: null, ask: null, notice: null, ...state, ...saved.extra };
          }
          // A 1 x 1 picture.
          if (command === "capture_image") {
            return "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGD4DwABBAEAX+XDtwAAAABJRU5ErkJggg==";
          }
          if (command === "saved_captures") return window.deleted ? 0 : 3;
          if (command === "delete_captures") window.deleted = true;
          if (command === "export_markdown") throw "Can't save the file: no room.";
          if (command === "get_settings") return view(saved.model);
          if (command === "save_settings") return view(args.input.model);
          if (command === "list_models") {
            return new Promise((resolve, reject) => window.lists.push({ resolve, reject }));
          }
        },
      };
    },
    { model, warning, questions, extra },
  );
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  await page.getByRole("heading", { name: "Settings", includeHidden: true }).waitFor({
    state: "attached",
  });
  return page;
}

const isOpen = (page) => page.locator("details").evaluate((details) => details.open);

async function answerList(page, error) {
  await page.waitForFunction(() => window.lists.length > 0);
  await page.evaluate((error) => {
    for (const list of window.lists.splice(0)) {
      if (error) list.reject(error);
      else list.resolve(["model-a"]);
    }
  }, error);
  await page.waitForTimeout(100);
}

async function save(page) {
  await page.getByLabel("Model", { exact: true }).fill("model-a");
  await page.getByRole("button", { name: "Save", exact: true }).click();
}

test("closes Settings only after the model list loads", async () => {
  const page = await openWindow();
  await answerList(page);
  assert.equal(await isOpen(page), true, "open without a model");
  await save(page);
  await page.waitForTimeout(100);
  assert.equal(await isOpen(page), true, "open while the list loads");
  await answerList(page);
  assert.equal(await isOpen(page), false);
  await page.close();
});

test("keeps Settings open and shows why when the key is rejected", async () => {
  const page = await openWindow();
  await answerList(page);
  await save(page);
  await answerList(page, "The key was rejected.");
  assert.equal(await isOpen(page), true);
  await page.getByText("The key was rejected.").waitFor({ state: "visible" });
  await page.close();
});

test("starts closed, and opens if the saved key no longer works", async () => {
  const page = await openWindow({ model: "model-a" });
  assert.equal(await isOpen(page), false);
  await answerList(page, "The key was rejected.");
  assert.equal(await isOpen(page), true);
  await page.close();
});

test("shows why the settings file could not be read", async () => {
  const warning = "Can't read the settings file.";
  const page = await openWindow({ warning });
  await page.getByText(warning).waitFor({ state: "visible" });
  await page.close();
});

test("offers to export only when there are answers", async () => {
  const empty = await openWindow();
  assert.equal(await empty.getByRole("button", { name: /Export/ }).count(), 0);
  await empty.close();

  const page = await openWindow({ questions: 1 });
  await page.getByRole("button", { name: "Export as PDF" }).click();
  await page.getByRole("button", { name: "Export as Markdown" }).click();
  await page.getByText("Can't save the file: no room.").waitFor();
  const calls = await page.evaluate(() => window.calls);
  assert.ok(calls.includes("print_results") && calls.includes("export_markdown"));
  await page.close();
});

test("prints every answer, and no settings or buttons", async () => {
  // More than three, so the main window shows them only on paper.
  const page = await openWindow({ questions: 5 });
  const last = page.getByText("Question number 5?");
  assert.equal(await last.isVisible(), false);
  await page.emulateMedia({ media: "print", colorScheme: "dark" });
  assert.equal(await last.isVisible(), true);
  assert.equal(await page.getByText("https://example.com/quiz").isVisible(), true);
  assert.equal(await page.locator("button:visible").count(), 0);
  assert.equal(await page.locator("details").isVisible(), false);
  await page.close();
});

const calls = (page) => page.evaluate(() => window.calls);

test("shows a picture with its provider, and sends it only on Send", async () => {
  const picture = {
    id: 7,
    to: { provider: "Claude", address: "https://api.anthropic.com", model: "m" },
    problem: null,
    sending: false,
  };
  const page = await openWindow({ extra: { picture } });
  await page.getByRole("img", { name: "The captured picture" }).waitFor();
  await page.getByText("To Claude (https://api.anthropic.com), model m.").waitFor();
  assert.ok(!(await calls(page)).includes("send_capture"));
  await page.getByRole("button", { name: "Send", exact: true }).click();
  assert.deepEqual(await page.evaluate(() => window.args.send_capture), { id: 7 });
  await page.getByRole("button", { name: "Discard" }).click();
  assert.deepEqual(await page.evaluate(() => window.args.discard_capture), { id: 7 });
  await page.close();
});

test("can't send a picture that has nowhere to go", async () => {
  const picture = { id: 1, to: null, problem: "No model is chosen.", sending: false };
  const page = await openWindow({ extra: { picture } });
  await page.getByText("No model is chosen.").waitFor();
  assert.equal(await page.getByRole("button", { name: "Send", exact: true }).isDisabled(), true);
  await page.close();
});

test("asks before the extension's capture", async () => {
  const page = await openWindow({ extra: { ask: { id: 3, source: "desktop" } } });
  await page.getByRole("button", { name: "Allow" }).click();
  assert.deepEqual(await page.evaluate(() => window.args.decide_capture), {
    id: 3,
    allowed: true,
  });
  await page.getByRole("button", { name: "Deny" }).click();
  assert.equal(await page.evaluate(() => window.args.decide_capture.allowed), false);
  await page.close();
});

test("shows the text read from a picture, and says if it was cut off", async () => {
  const extra = {
    page: { title: "Screen capture", url: "", text: "What is 6 x 7?" },
    read: { cutOff: true },
  };
  const page = await openWindow({ questions: 1, extra });
  await page.getByText("What is 6 x 7?").waitFor({ state: "visible" });
  await page.getByText("The text was cut off").waitFor({ state: "visible" });
  await page.getByText("Question number 1?").waitFor({ state: "visible" });
  await page.close();
});

test("deletes saved captures only after a second click", async () => {
  const page = await openWindow();
  await page.getByRole("button", { name: "Delete saved captures (3)" }).click();
  assert.ok(!(await calls(page)).includes("delete_captures"));
  await page.getByRole("button", { name: "Delete", exact: true }).click();
  await page.getByRole("button", { name: /Delete saved/ }).waitFor({ state: "detached" });
  assert.ok((await calls(page)).includes("delete_captures"));
  await page.close();
});
