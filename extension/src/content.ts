import type { Page } from "./messages";

// The background worker injects this file on demand and then calls the function,
// so it must stay safe to inject into one page more than once.
declare global {
  var hybridAppReadPage: (() => Page) | undefined;
}

globalThis.hybridAppReadPage = () => ({
  title: document.title,
  url: location.href,
  elementCount: document.querySelectorAll("*").length,
});
