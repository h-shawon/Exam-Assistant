import type { Page } from "./messages";

// The background worker injects this file on demand and then calls the function,
// so it must stay safe to inject into one page more than once.
declare global {
  var examAssistantReadPage: (() => Page) | undefined;
}

globalThis.examAssistantReadPage = () => {
  const selected = window.getSelection()?.toString().trim();
  return {
    title: document.title,
    url: location.href,
    // Documents such as SVG files have no body.
    text: selected || (document.body?.innerText.trim() ?? ""),
  };
};
