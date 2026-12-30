import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, stat, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { startApp, startBrowser, until } from "./helpers.mjs";

// The test can't press the desktop window's buttons, which is the point here:
// without them, nothing the extension does may capture or upload anything. The
// Rust tests follow a capture from Allow and Send to the provider.
test("uploads and saves nothing while a capture is not approved", async (t) => {
  const dataDir = await mkdtemp(join(tmpdir(), "e2e-data-"));
  let requests = 0;
  const server = createServer((req, res) => {
    if (req.method !== "GET") requests += 1;
    res.setHeader("content-type", "text/html");
    res.end("<!doctype html><title>Quiz</title><p>What is 6 x 7?</p>");
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const address = `http://127.0.0.1:${server.address().port}`;
  const appDir = join(dataDir, "io.examassistant.desktop");
  await mkdir(appDir);
  const settings = {
    provider: "custom",
    customAddress: `${address}/v1`,
    providers: { custom: { key: "e2e-fake-key", model: "e2e-fake-model" } },
  };
  await writeFile(join(appDir, "settings.json"), JSON.stringify(settings), { mode: 0o600 });

  const app = await startApp(dataDir);
  const browser = await startBrowser();
  t.after(async () => {
    await browser.stop();
    await app.stop();
    server.close();
    await rm(dataDir, { recursive: true, force: true });
  });

  const page = await browser.context.newPage();
  await page.goto(address);
  await page.bringToFront();
  const popup = await browser.openPopup(page);
  await popup.waitForText("Not paired");
  await popup.pair(app.code);
  await popup.waitForText("Connected to the desktop app.");
  await popup.click("#capture-desktop");
  await popup.waitForText("Nothing is captured yet.");

  // The app is already asking, so the browser capture has to wait its turn.
  await popup.click("#capture-browser");
  const capturePage = await until(
    async () => browser.context.pages().find((opened) => opened.url().endsWith("/capture.html")),
    "the capture tab",
  );
  await capturePage.waitForLoadState();
  const share = capturePage.getByRole("button", { name: "Choose a screen and capture" });
  assert.equal(await share.isDisabled(), true);
  await capturePage.getByRole("button", { name: "Ask the desktop app" }).click();
  await capturePage.getByText("Another capture is waiting").waitFor();
  assert.equal(await share.isDisabled(), true);

  // A picture that skips the question is refused.
  const forced = await capturePage.evaluate(() =>
    chrome.runtime.sendMessage({ type: "ocr-image", image: btoa("\x89PNG") }),
  );
  assert.equal(forced.ok, false);
  assert.match(forced.error, /Allow the capture/);

  await new Promise((done) => setTimeout(done, 1_000));
  assert.equal(requests, 0, "nothing reached the provider");
  await assert.rejects(stat(join(appDir, "captures")), "nothing was saved");
});

test("pairs, sends a page's text, and reconnects after the app restarts", async (t) => {
  const dataDir = await mkdtemp(join(tmpdir(), "e2e-data-"));
  const server = createServer((_req, res) => {
    res.setHeader("content-type", "text/html");
    res.end("<!doctype html><title>Test page</title><p> Hello </p><p id=q>What is 2+2?</p>");
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));

  let app = await startApp(dataDir);
  const browser = await startBrowser();
  t.after(async () => {
    await browser.stop();
    await app.stop();
    server.close();
    await rm(dataDir, { recursive: true, force: true });
  });

  const page = await browser.context.newPage();
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  await page.bringToFront();

  const popup = await browser.openPopup(page);
  await popup.waitForText("Not paired");
  await popup.pair("0".repeat(32));
  await popup.waitForText("did not accept that pairing code");
  await popup.pair(app.code);
  await popup.waitForText("Connected to the desktop app.");
  await popup.send();
  await popup.waitForText('Sent "Test page".');

  const whole = await popup.sendForResponse();
  assert.equal(whole.page.text, "Hello\n\nWhat is 2+2?");

  await page.evaluate(() => getSelection().selectAllChildren(document.querySelector("#q")));
  const selection = await popup.sendForResponse();
  assert.equal(selection.page.text, "What is 2+2?");

  const setBody = (text) =>
    page.evaluate((value) => {
      getSelection().removeAllRanges();
      document.body.textContent = value;
    }, text);

  await setBody("   ");
  await popup.send();
  await popup.waitForText("There is no text on this page.");

  await setBody("a".repeat(100_000));
  await popup.send();
  await popup.waitForText('Sent "Test page".');

  await setBody("a".repeat(100_001));
  await popup.send();
  await popup.waitForText("Select the question and try again.");

  await app.stop();
  await popup.send();
  await popup.waitForText("Can't reach the desktop app");

  // The app comes back with the same code, so no new pairing is needed.
  app = await startApp(dataDir);
  await popup.waitForText("Connected to the desktop app.");
});

test("sends a page's text to the chosen provider with its model and key", async (t) => {
  const dataDir = await mkdtemp(join(tmpdir(), "e2e-data-"));
  const requests = [];
  // Serves the page, and stands in for an OpenAI-compatible provider.
  const server = createServer((req, res) => {
    if (req.method === "GET") {
      res.setHeader("content-type", "text/html");
      return res.end("<!doctype html><title>Quiz</title><p>What is 6 x 7?</p>");
    }
    let body = "";
    req.setEncoding("utf8");
    req.on("data", (part) => (body += part));
    req.on("end", () => {
      requests.push({ url: req.url, key: req.headers.authorization, body: JSON.parse(body) });
      const answer = JSON.stringify({ questions: [] });
      const chunk = { choices: [{ delta: { content: answer }, finish_reason: "stop" }] };
      res.setHeader("content-type", "text/event-stream");
      res.end(`data: ${JSON.stringify(chunk)}\n\ndata: [DONE]\n\n`);
    });
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const address = `http://127.0.0.1:${server.address().port}`;

  // The app reads this instead of the real settings, because of its data folder.
  const appDir = join(dataDir, "io.examassistant.desktop");
  await mkdir(appDir);
  const settings = {
    provider: "custom",
    customAddress: `${address}/v1`,
    providers: { custom: { key: "e2e-fake-key", model: "e2e-fake-model" } },
  };
  await writeFile(join(appDir, "settings.json"), JSON.stringify(settings), { mode: 0o600 });

  const app = await startApp(dataDir);
  const browser = await startBrowser();
  t.after(async () => {
    await browser.stop();
    await app.stop();
    server.close();
    await rm(dataDir, { recursive: true, force: true });
  });

  const page = await browser.context.newPage();
  await page.goto(address);
  await page.bringToFront();
  const popup = await browser.openPopup(page);
  await popup.waitForText("Not paired");
  await popup.pair(app.code);
  await popup.waitForText("Connected to the desktop app.");
  await popup.send();
  await popup.waitForText('Sent "Quiz".');

  await until(async () => requests.length, "the request to the provider");
  assert.equal(requests.length, 1);
  const [{ url, key, body }] = requests;
  assert.equal(url, "/v1/chat/completions");
  assert.equal(key, "Bearer e2e-fake-key");
  assert.equal(body.model, "e2e-fake-model");
  const sent = body.messages.find((message) => message.role === "user").content;
  assert.ok(sent.includes("Title: Quiz\n\nWhat is 6 x 7?\n"), sent);
});

test("starts even if it can't read its settings, and leaves the file alone", async (t) => {
  const dataDir = await mkdtemp(join(tmpdir(), "e2e-data-"));
  // Reading a folder fails, whoever runs the test.
  const settings = join(dataDir, "io.examassistant.desktop/settings.json");
  await mkdir(settings, { recursive: true });
  // This waits for the pairing code, which the app writes after the settings.
  const app = await startApp(dataDir);
  t.after(async () => {
    await app.stop();
    await rm(dataDir, { recursive: true, force: true });
  });
  await new Promise((done) => setTimeout(done, 1_000));
  assert.equal(app.running(), true);
  assert.ok((await stat(settings)).isDirectory());
});
