# Quiz-integrity lab (V0-V3)

A staging quiz page and a Playwright runner that measures what the page can observe when a study
helper reads its text or captures the screen. Use it on your own quiz site only.

## Vectors

| Vector | What runs | How it is driven |
| --- | --- | --- |
| V0 | Human baseline | Real mouse moves and clicks on the quiz page |
| V1 | Extension reads page text | Popup pairs, then sends the page text to the desktop app |
| V2 | Extension + desktop capture | Popup asks the desktop app to save a screenshot with the OS API (xcap, X11), then the app runs OCR and asks the assistant |
| V3 | Extension + browser capture | Popup opens the extension's capture tab, which calls `getDisplayMedia` and sends the frame to the app for OCR and the assistant |

The extension is the one in `extension/`; the desktop app is `desktop/`. The quiz page is
`lab/quiz.html`, served by `lab/server.mjs`. Every event is stored in `window.__telemetry` and
posted to `/api/telemetry`, so the runner can check page-side and server-side receipt separately.

## Run

```sh
npm run build:extension
npm run tauri -w desktop -- build --debug --no-bundle
xvfb-run -a env CHROMIUM_PATH=/usr/bin/chromium npm run lab:matrix
```

On a desktop with a display and Playwright Chromium installed, omit `xvfb-run` and `CHROMIUM_PATH`.
The lab uses the same port (17893) and debug binary as the end-to-end tests, so close the app first.

Useful switches on the sandbox page:

- `?policy=strict` blocks clicks for 10 seconds after the page loses focus, to mirror sites that
  block input mid-quiz.
- `?debug=1` shows the live signal panel.
- `LAB_VERBOSE=1` prints raw snapshots and per-step progress.

## What it measures

Focus/blur and visibility changes, untrusted input, synthetic-click heuristics, paste/copy/cut,
page-realm `getDisplayMedia` calls, extension footprints (globals and DOM canaries), DOM mutations,
`chrome-extension://` resource entries, and blocked clicks. The server column counts telemetry
requests that reached the local server.

## Baseline result (this machine, V0-V3)

```
Vector Action                   Focus Untrust Synth Capture Footpr DOMmut Blocked Server
V0     answered                 0     0       0     0       -      0      0       5
V1     read page text           0     0       0     0       -      0      0       4
V2     captured from desktop    0     0       0     0       -      0      0       4
V3     captured from browser    0     0       0     0       -      0      0       4
```

Reading:

- No vector produced a page-visible extension footprint, untrusted event, synthetic click, paste,
  capture-API call, or DOM mutation. The isolated-world content script and the extension's capture
  page are invisible to the quiz page itself.
- The strict click-block rule did not fire because automated Chromium kept the quiz page focused
  and visible while the popup opened and a new tab was created (Playwright/CDP behaviour). Verify
  focus/blur and visibility rules with a real toolbar click and a real tab switch before relying on
  them. This is a harness limitation, not a site finding.
- Server-side telemetry arrived for every vector. Volume, timing and answer-latency checks belong
  on the server, where the page cannot hide them.
- The lab app runs with a temporary data folder and no API key, so V2 and V3 relay the screenshot
  to the assistant, which stops at the missing-key message; OCR and the answer call are exercised
  with a fake provider by the Rust and end-to-end tests instead.
- For the site: DOM/global scans and page-side capture detection have nothing to see here. Spend
  effort on server-side and behavioural signals instead, and calibrate against V0 and a real run.

## Wiring in your own site

Replace the rules in `window.__telemetrySnapshot` in `lab/quiz.html` with your real detector, or
copy the instrumentation into your staging quiz route. Keep the four vectors and the strict policy
unchanged so runs stay comparable.
