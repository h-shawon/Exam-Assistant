import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { startApp, startBrowser } from "./helpers.mjs";

test("pairs, sends a page, and reconnects after the app restarts", async (t) => {
  const dataDir = await mkdtemp(join(tmpdir(), "e2e-data-"));
  const server = createServer((_req, res) => {
    res.setHeader("content-type", "text/html");
    res.end("<!doctype html><title>Test page</title><p>Hello</p>");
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

  await app.stop();
  await popup.send();
  await popup.waitForText("Can't reach the desktop app");

  // The app comes back with the same code, so no new pairing is needed.
  app = await startApp(dataDir);
  await popup.waitForText("Connected to the desktop app.");
});
