# Exam Assistant

A study and practice helper. It reads a question from a web page or a screen capture, asks the LLM provider you choose, and shows the answer with an explanation. It is a Tauri v2 desktop app and a Manifest V3 browser extension that talk over a local WebSocket. AI answers can be wrong.

## Set up

Install [Node.js](https://nodejs.org) 22 or later, [Rust](https://rustup.rs), and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your system. Then:

```sh
npm install
npm run build:extension
npm run dev:desktop
```

To load the extension in Chrome, Edge or another Chromium browser (version 120 or later):

1. Open `chrome://extensions` and turn on Developer mode.
2. Choose "Load unpacked" and pick `extension/dist`.
3. Open the extension from the toolbar and paste the pairing code that the desktop app shows. You only do this once.

## Use

### Choose a provider

In the app, open "Settings and pairing". Choose Claude, OpenAI, Gemini, OpenRouter, Groq, DeepSeek or another OpenAI-compatible service, which also needs an address. Enter an API key and a model, then "Save". The app lists the provider's models to pick from, and you can type a name instead.

Each provider keeps its own key and model. The key field stays empty afterwards: a saved key is never shown again. Leave it empty to keep the key, or use "Remove key". A custom address must use `https`, except on this computer, and changing it forgets its key.

### Answer a page

"Answer the question on this page" in the extension sends the title, address and text of the current tab. If you select text first, only that part is sent. The app sends the title and text to the provider, and shows the questions it finds with their answers and explanations. More than three questions open in a separate results window.

While the answer is being made you can "Cancel". After an error, "Try again" repeats the request.

### Answer a capture

There are three buttons: "Capture screen" in the app, and "Capture screen (desktop)" and "Capture screen (browser)" in the extension. The browser one opens a page where you choose a screen, window or tab. A capture is never uploaded by itself:

1. A capture that the extension asks for must first be allowed in the desktop window. The window's own button needs no second approval.
2. For a desktop capture the app hides its windows. It then shows the picture with the provider, address and model it would go to.
3. Only "Send" uploads it. The model reads its text, then that text goes through the same answer prompt as a page. The model must accept images. The text that was read is shown with the answer, and the window says if it was cut off.

The picture is kept in memory and is dropped once its text has been read, or on Discard or Cancel. If it can't be read, it stays in the window to be sent again or discarded. It is never saved.

### Export

"Export as Markdown" saves the questions, answers and explanations to a file you choose. "Export as PDF" opens the print dialog, where you save as PDF.

### Where the app keeps its data

The settings, keys and pairing code are in the folder `io.examassistant.desktop`: under `~/.local/share` on Linux, `~/Library/Application Support` on macOS and `%APPDATA%` on Windows. Builds made before the app was called Exam Assistant used another folder, which this app does not read. Enter the settings again, pair the extension again, and delete the old folder yourself when you no longer need it.

## Layout

| Path | Contents |
| --- | --- |
| `desktop/src` | React frontend |
| `desktop/src-tauri/src/lib.rs` | Tauri setup and commands |
| `desktop/src-tauri/src/assistant.rs` | State of the latest page or picture |
| `desktop/src-tauri/src/capture.rs` | Screenshots of the screen, kept in memory |
| `desktop/src-tauri/src/export.rs` | Answers as a Markdown file |
| `desktop/src-tauri/src/bridge.rs` | WebSocket server |
| `desktop/src-tauri/src/pairing.rs` | Pairing code |
| `desktop/src-tauri/src/settings.rs` | Provider, model and key settings |
| `desktop/src-tauri/src/llm` | Calls to the provider (`claude.rs`, `openai.rs`) |
| `extension/src/background.ts` | Service worker: reads the tab and handles the popup |
| `extension/src/connection.ts` | WebSocket client |
| `extension/src/content.ts` | Reads the page |
| `extension/src/capture.ts`, `extension/static/capture.html` | Browser capture page |
| `e2e` | Tests of the extension against the real app, and of the window with a faked backend |
| `lab` | Staging quiz page and a detection matrix |

The message types are written twice, in `extension/src/messages.ts` and in `bridge.rs`. Change them together.

## Known limits

- The extension doesn't check that it is talking to the desktop app. If the app is closed, or starts after another program has taken port 17893, that program can receive the pairing code, the text of the pages you send and the pictures from "Capture screen (browser)". It can also say that a capture was allowed when you were never asked. Keep the app open while you use the extension, and don't send pages or captures with private information.
- Desktop capture takes the first monitor in the system's list, which may not be the primary one. On Wayland, xcap lists the monitors through X11 (XWayland), and the picture comes from the desktop's screenshot portal. The portal writes a file, which the app reads and deletes, also after an error. If the app or the computer stops in that moment, the file stays where the portal put it, often in your Pictures folder. The system may ask you to allow screenshots.
- A capture is read by the chosen model. If it does not accept images, the app shows an error and makes no answer.
- The extension is for Chromium browsers. It is loaded unpacked and is not in a store.

## Security

- The title and text of a page you send go to the provider you chose. Don't send pages with private information.
- API keys are saved unencrypted, in a file that only your user can read.
- Captures are kept in memory and uploaded only after you press Send. If there are screenshots under `captures/` in the data folder, "Delete saved captures" removes them.
- Any program of yours that can read the pairing code can ask for a capture. It gets nothing unless you press Allow and then Send.
- The server listens on `127.0.0.1:17893` only. It refuses clients without a `chrome-extension://` origin, which stops web pages from connecting, and it requires the pairing code.
- The extension can read a tab only after you open it on that tab. It doesn't ask for access to all sites.

## Test

```sh
npm run typecheck
npm run test:rust
npx playwright-core install chromium
npm run test:e2e
```

The end-to-end test runs on Linux and opens the app window, so it needs a display (or `xvfb-run`). Close the app first, because both use the same port.

## Detection lab

`lab/` holds a staging quiz page and a Playwright runner that compares four vectors: a human baseline (V0), the extension reading page text (V1), the desktop capture (V2) and the browser capture (V3). It records the signals a quiz page can observe and prints a table. See `lab/README.md` for what it measures and the baseline result. The runner can't press "Allow" or "Send" in the desktop window, so V2 and V3 no longer complete.

```sh
npm run build:extension
npm run tauri -w desktop -- build --debug --no-bundle
xvfb-run -a env CHROMIUM_PATH=/usr/bin/chromium npm run lab:matrix
```

## Package

`npm run build:desktop` writes installers for the system it runs on to `desktop/src-tauri/target/release/bundle`. On Linux this includes a `.deb` package. To package the extension, run `npm run build:extension` and zip the contents of `extension/dist`.
