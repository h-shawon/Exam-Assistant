import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { startApp, startBrowser } from "./helpers.mjs";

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
