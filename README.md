# Hybrid App

A Tauri v2 desktop app and a Manifest V3 browser extension that talk over a local WebSocket.

"Hybrid App" and `com.example.hybridapp` are placeholders. Before you release anything, change them in `desktop/src-tauri/tauri.conf.json`, `desktop/index.html`, `desktop/src/App.tsx`, `extension/static/` and `e2e/helpers.mjs`.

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

"Answer the question on this page" then sends the title, address and text of the current tab. If you select text first, only that part is sent. The app sends the title and text to the LLM provider chosen in its Settings, and shows the questions it finds with their answers and explanations. More than three questions open in a separate results window. AI answers can be wrong.

## Layout

| Path | Contents |
| --- | --- |
| `desktop/src` | React frontend |
| `desktop/src-tauri/src/assistant.rs` | State of the latest page |
| `desktop/src-tauri/src/bridge.rs` | WebSocket server |
| `desktop/src-tauri/src/pairing.rs` | Pairing code |
| `desktop/src-tauri/src/settings.rs` | Provider, model and key settings |
| `desktop/src-tauri/src/llm` | Calls to the provider (`claude.rs`, `openai.rs`) |
| `extension/src/background.ts` | Service worker: reads the tab and handles the popup |
| `extension/src/connection.ts` | WebSocket client |
| `extension/src/content.ts` | Reads the page |
| `e2e` | Tests of the extension against the real app |

The message types are written twice, in `extension/src/messages.ts` and in `bridge.rs`. Change them together.

## Known limits

- The extension doesn't check that it is talking to the desktop app. If the app is closed, or starts after another program has taken port 17893, that program can receive the pairing code and the text of the pages you send. Keep the app open while you use the extension, and don't send pages with private information.

## Security

- The title and text of a page you send go to the provider you chose. Don't send pages with private information.
- API keys are saved unencrypted, in a file that only your user can read.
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

## Package

`npm run build:desktop` writes installers for the system it runs on to `desktop/src-tauri/target/release/bundle`. To package the extension, zip the contents of `extension/dist`.
