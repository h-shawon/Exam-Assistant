import type { PopupRequest, PopupResponse } from "./messages";

const askButton = document.querySelector<HTMLButtonElement>("#ask")!;
const captureButton = document.querySelector<HTMLButtonElement>("#capture")!;
const result = document.querySelector<HTMLElement>("#result")!;

const MAX_SIDE = 1600;
const JPEG_QUALITY = 0.85;

/** Sends a request to the worker and fails unless the desktop app accepted it. */
async function toDesktop(request: PopupRequest) {
  const response: PopupResponse = await chrome.runtime.sendMessage(request);
  if (!response.ok) throw new Error(response.error);
  if (response.status !== "connected") throw new Error("The desktop app is not connected.");
}

const explain = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** Asks first: the screen is not captured until the desktop window allows it. */
async function ask() {
  askButton.disabled = true;
  captureButton.disabled = true;
  result.textContent = "Allow or deny the capture in the desktop window.";
  try {
    await toDesktop({ type: "ask-capture" });
    result.textContent = "Allowed. Now choose what to capture.";
    captureButton.disabled = false;
  } catch (error) {
    result.textContent = explain(error);
    askButton.disabled = false;
  }
}

/** Captures one frame, scales it, and hands it to the desktop app to show. */
async function captureScreen() {
  // One approval is for one picture.
  captureButton.disabled = true;
  result.textContent = "";
  try {
    const stream = await navigator.mediaDevices.getDisplayMedia({ video: true, audio: false });
    let image = "";
    let width = 0;
    let height = 0;
    try {
      const video = document.createElement("video");
      video.srcObject = stream;
      video.muted = true;
      await video.play();
      await new Promise<void>((done) => requestAnimationFrame(() => done()));
      if (!video.videoWidth || !video.videoHeight) {
        throw new Error("The screen sharing picker returned no picture.");
      }
      const scale = Math.min(1, MAX_SIDE / Math.max(video.videoWidth, video.videoHeight));
      width = Math.round(video.videoWidth * scale);
      height = Math.round(video.videoHeight * scale);
      const canvas = document.createElement("canvas");
      canvas.width = width;
      canvas.height = height;
      const context = canvas.getContext("2d");
      if (!context) throw new Error("Can't prepare the screen capture.");
      context.drawImage(video, 0, 0, width, height);
      const dataUrl = canvas.toDataURL("image/jpeg", JPEG_QUALITY);
      image = dataUrl.slice(dataUrl.indexOf(",") + 1);
    } finally {
      for (const track of stream.getTracks()) track.stop();
    }

    await toDesktop({ type: "ocr-image", image });
    result.textContent =
      `Captured ${width}×${height}. The picture is in the desktop window: ` +
      "press Send or Discard there. Nothing is uploaded yet.";
  } catch (error) {
    result.textContent = explain(error);
  }
  askButton.disabled = false;
}

askButton.addEventListener("click", () => void ask());
captureButton.addEventListener("click", () => void captureScreen());
