const PREVIEW_DOCUMENT = "preview-frame.html";

export function mountHtmlPreview(frame, html) {
  function receiveReady(event) {
    // A removed frame has no window, and neither does a late message from one.
    const target = frame.contentWindow;
    if (!target || event.source !== target || event.origin !== "null" || event.data !== "keel:preview-ready") return;
    clearTimeout(timeout);
    window.removeEventListener("message", receiveReady);
    target.postMessage({ type: "keel:preview-html", html }, "*");
  }

  window.addEventListener("message", receiveReady);
  const timeout = setTimeout(() => {
    window.removeEventListener("message", receiveReady);
    if (!frame.isConnected) return;
    const message = document.createElement("p");
    message.className = "viewer-empty";
    message.textContent = "Could not open this preview. You can still open the saved HTML in a browser.";
    frame.replaceWith(message);
  }, 4000);

  const convertFileSrc = window.__TAURI__?.core?.convertFileSrc;
  frame.src = convertFileSrc ? convertFileSrc(PREVIEW_DOCUMENT, "keel-preview") : PREVIEW_DOCUMENT;
}
