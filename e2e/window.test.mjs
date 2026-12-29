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
async function openWindow({ model = "", warning = null } = {}) {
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
      window.__TAURI_INTERNALS__ = {
        metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
        transformCallback: (callback) => callbacks.push(callback) - 1,
        invoke: async (command, args) => {
          if (command === "plugin:event|listen") return 1;
          if (command === "bridge_state") return { pairingCode: "c", connections: 0, error: null };
          if (command === "assistant_state") return { page: null, status: "waiting" };
          if (command === "get_settings") return view(saved.model);
          if (command === "save_settings") return view(args.input.model);
          if (command === "list_models") {
            return new Promise((resolve, reject) => window.lists.push({ resolve, reject }));
          }
        },
      };
    },
    { model, warning },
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
  await page.getByRole("button", { name: "Save" }).click();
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
