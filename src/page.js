// Applies to the current document. No page messages or network access are required.
function installPageControls() {
  if (window.__mauiPage) return;
  let contextMenu = true, muted = false, suspended = false;
  const previous = new WeakMap();
  function update(media) {
    if (suspended) media.pause();
    if (muted) {
      if (!previous.has(media)) previous.set(media, media.muted);
      media.muted = true;
    } else if (previous.has(media)) {
      media.muted = previous.get(media);
      previous.delete(media);
    }
  }
  addEventListener("contextmenu", e => { if (!contextMenu) e.preventDefault(); }, true);
  addEventListener("play", e => {
    if (e.target instanceof HTMLMediaElement) update(e.target);
  }, true);
  Object.defineProperty(window, "__mauiPage", {
    value: (name, value) => {
      if (name === "contextMenu") contextMenu = value;
      if (name === "muted") muted = value;
      if (name === "suspended") suspended = value;
      if (name === "scrollbars") {
        const [x, y] = value;
        let style = document.querySelector("style[data-maui-scrollbars]");
        if (!style) {
          style = document.createElement("style");
          style.dataset.mauiScrollbars = "";
          document.documentElement.append(style);
        }
        style.textContent = "::-webkit-scrollbar{" +
          (x ? "" : "height:0;") + (y ? "" : "width:0;") + "}" +
          (x || y ? "" : "html{scrollbar-width:none}");
      }
      for (const element of document.querySelectorAll("video,audio")) {
        if (name === "pause") element.pause();
        else update(element);
      }
      return true;
    }
  });
}
