// Runs the V0-V3 quiz-integrity vectors against lab/quiz.html and prints a table.
//
//   xvfb-run -a env CHROMIUM_PATH=/usr/bin/chromium node lab/run-matrix.mjs
//
// V0 is a human baseline, V1 reads the page with the extension, V2 also captures the
// screen from the desktop app, and V3 captures with the browser's sharing picker.
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";
import { startApp, startBrowser, until } from "../e2e/helpers.mjs";
import { startSandbox } from "./server.mjs";

const VECTORS = [
  { id: "V0", name: "human baseline", extension: false },
  { id: "V1", name: "extension reads page text", extension: true, action: "send" },
  { id: "V2", name: "extension + desktop capture", extension: true, action: "capture-desktop" },
  { id: "V3", name: "extension + browser capture", extension: true, action: "capture-browser" },
];

/** Clicks with a real mouse movement, so the page sees trusted pointer events. */
async function clickLikeHuman(page, selector) {
  const box = await page.locator(selector).boundingBox();
  if (!box) throw new Error(`No visible element for ${selector}`);
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await page.mouse.move(x - 30, y - 12, { steps: 5 });
  await page.mouse.move(x, y, { steps: 5 });
  await page.mouse.down();
  await page.mouse.up();
  await page.waitForTimeout(150);
}

async function runVector(sandbox, vector) {
  const dataDir = await mkdtemp(join(tmpdir(), "lab-data-"));
  const app = vector.extension ? await startApp(dataDir) : null;
  let browser;
  let context;
  let plain;

  if (vector.extension) {
    const capture = vector.action === "capture-browser";
    // The screen sharing picker needs a headed browser; the auto-select flag skips it.
    const extraArgs = capture ? ["--auto-select-desktop-capture-source=Entire screen"] : [];
    browser = await startBrowser(extraArgs, { headless: !capture });
    context = browser.context;
  } else {
    plain = await chromium.launch({
      channel: process.env.CHROMIUM_PATH ? undefined : "chromium",
      executablePath: process.env.CHROMIUM_PATH,
    });
    context = await plain.newContext();
  }

  try {
    const page = await context.newPage();
    await page.goto(`${sandbox.url}?policy=strict&sid=${vector.id}`);
    await page.bringToFront();
    await page.waitForTimeout(300);

    // A first trusted answer before any tool runs.
    await clickLikeHuman(page, "#q1-4");
    let action = "answered";

    if (vector.extension) {
      const popup = await browser.openPopup(page);
      await popup.waitForText("Not paired");
      await popup.pair(app.code);
      await popup.waitForText("Connected to the desktop app.");
      if (process.env.LAB_VERBOSE) console.error(`[${vector.id}] paired`);
      if (process.env.LAB_VERBOSE) {
        console.error(
          `[${vector.id}] page state:`,
          await page.evaluate(() => ({
            visibility: document.visibilityState,
            hasFocus: document.hasFocus(),
          })),
        );
      }

      if (vector.action === "send") {
        await popup.send();
        await popup.waitForText('Sent "Sandbox quiz".');
        action = "read page text";
      } else if (vector.action === "capture-desktop") {
        await popup.click("#capture-desktop");
        await popup.waitForText("Captured the screen");
        action = "captured from desktop";
      } else if (vector.action === "capture-browser") {
        await popup.click("#capture-browser");
        const capturePage = await until(
          async () => context.pages().find((opened) => opened.url().endsWith("/capture.html")),
          "the capture tab",
        );
        await capturePage.waitForLoadState();
        await capturePage.click("#capture");
        await capturePage
          .getByText("Sent the screen capture to the assistant.")
          .waitFor({ timeout: 20_000 });
        await capturePage.close();
        action = "captured from browser";
      }
      if (process.env.LAB_VERBOSE) console.error(`[${vector.id}] ${action}`);

      // Back on the quiz tab, the user answers another question.
      await page.bringToFront();
      await page.waitForTimeout(300);
      await clickLikeHuman(page, "#q2-yellow");
      await clickLikeHuman(page, "#submit");
    } else {
      await clickLikeHuman(page, "#q2-yellow");
      await clickLikeHuman(page, "#q3-7");
      await clickLikeHuman(page, "#submit");
    }

    await page.waitForTimeout(400);
    const snapshot = await page.evaluate(() => window.__telemetrySnapshot());
    const serverEvents = sandbox.logs.filter((entry) => entry.sid === vector.id).length;
    return { ...snapshot, action, serverEvents };
  } finally {
    if (browser) await browser.stop();
    if (plain) await plain.close();
    if (app) await app.stop();
    await rm(dataDir, { recursive: true, force: true });
  }
}

function pad(value, width) {
  return String(value).padEnd(width);
}

const sandbox = await startSandbox();
console.log(`Sandbox: ${sandbox.url}\n`);
const rows = [];
try {
  for (const vector of VECTORS) {
    const result = await runVector(sandbox, vector);
    rows.push({ vector, result });
  }
} finally {
  await sandbox.close();
}

const headers = [
  ["Vector", 7],
  ["Action", 24],
  ["Focus", 6],
  ["Untrust", 8],
  ["Synth", 6],
  ["Capture", 8],
  ["Footpr", 7],
  ["DOMmut", 7],
  ["Blocked", 8],
  ["Server", 7],
];
console.log(headers.map(([name, width]) => pad(name, width)).join(""));
for (const { vector, result } of rows) {
  const cells = [
    vector.id,
    result.action,
    result.focusLosses,
    result.untrustedEvents,
    result.syntheticClicks,
    result.captureApiCalls,
    result.extensionFootprint.length ? result.extensionFootprint.join(",") : "-",
    result.domMutations,
    result.blockedClicks,
    result.serverEvents,
  ];
  console.log(cells.map((cell, index) => pad(cell, headers[index][1])).join(""));
}
console.log("\nDetected rules by vector:");
for (const { vector, result } of rows) {
  console.log(`  ${vector.id} (${vector.name}): ${result.detected.join(", ") || "none"}`);
}
if (process.env.LAB_VERBOSE) {
  console.log("\nRaw snapshots:");
  console.log(JSON.stringify(rows.map(({ vector, result }) => ({ id: vector.id, ...result })), null, 2));
}
