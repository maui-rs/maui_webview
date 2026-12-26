// The iframe owns its browsing context. Browser same-origin checks also apply to this API.
const sessions = new Map();

class Browser {
  events = [];
  waiting = [];
  constructor(r) {
    this.options = r;
    const frame = (this.frame = document.createElement("iframe"));
    frame.title = r.iframe.title ?? "Web content";
    frame.allowFullscreen = r.iframe.allowFullscreen;
    if (r.iframe.allow) frame.allow = r.iframe.allow;
    if (r.iframe.referrerPolicy) frame.referrerPolicy = r.iframe.referrerPolicy;
    frame.style.cssText = "position:fixed;border:0;display:none;z-index:1";
    frame.style.background =
      "rgba(" +
      r.background.slice(0, 3).join(",") +
      "," +
      r.background[3] / 255 +
      ")";
    frame.sandbox =
      "allow-same-origin allow-forms allow-modals" +
      (r.iframe.allowDownloads ? " allow-downloads" : "") +
      (r.javascript ? " allow-scripts" : "") +
      (r.allowPopups ? " allow-popups" : "");
    this.message = (event) => {
      if (
        event.source !== frame.contentWindow ||
        !r.messageOrigins.includes(event.origin)
      )
        return;
      const raw = event.data?.mauiWebView;
      if (typeof raw !== "string" || raw.length > 1048576) return;
      try {
        const data = JSON.parse(raw);
        if (data.kind === "message" && r.channels.includes(data.data?.name))
          this.push("message", { ...data.data, origin: event.origin });
        if (data.kind === "console" && r.console)
          this.push("console", data.data);
      } catch {}
    };
    window.addEventListener("message", this.message);
    frame.onload = () => {
      if (!this.started) return;
      let url = this.url;
      try {
        url = frame.contentWindow.location.href;
        if (r.javascript) {
          if (r.messageOrigins.includes(window.origin) && r.bridge) {
            const send = (kind, data) => {
              const mauiWebView = JSON.stringify({kind, data});
              window.parent.postMessage({mauiWebView}, window.origin);
            };
            const args = JSON.stringify([r.channels, r.console]);
            frame.contentWindow.eval("(" + r.bridge + ")(..." + args + ", " + send + ")");
          }
          if (r.start) frame.contentWindow.eval(r.start);
          if (r.end) frame.contentWindow.eval(r.end);
        }
        this.push("title", frame.contentDocument.title);
      } catch (e) {
        if (e.name !== "SecurityError") this.push("error", String(e));
      }
      this.push("finished", url);
    };
    document.body.append(frame);
  }
  push(kind, data) {
    const event = { kind, data };
    if (this.waiting.length) this.waiting.shift().resolve(event);
    else {
      if (this.events.length >= 128) this.events.shift();
      this.events.push(event);
    }
  }
  run(r) {
    const frame = this.frame,
      win = frame.contentWindow;
    switch (r.op) {
      case "javascript":
        this.options.javascript = r.enabled;
        frame.sandbox.toggle("allow-scripts", r.enabled);
        return null;
      case "popups":
        this.options.allowPopups = r.enabled;
        frame.sandbox.toggle("allow-popups", r.enabled);
        return null;
      case "background":
        frame.style.background = "rgba(" + r.background.slice(0, 3).join(",") +
          "," + r.background[3] / 255 + ")";
        return null;
      case "scripts":
        this.options.channels = r.channels ?? this.options.channels;
        this.options.start = r.start;
        this.options.end = r.end;
        return null;
      case "close":
        window.removeEventListener("message", this.message);
        frame.remove();
        this.waiting
          .splice(0)
          .forEach((w) => w.reject(Error("WebView closed")));
        sessions.delete(r.id);
        return null;
      case "place": {
        const [x, y, w, h] = r.rect;
        let clipPath = "none";
        if (r.clip) {
          const [left, top, width, height] = r.clip;
          const inset = [top, w - left - width, h - top - height, left];
          clipPath = "inset(" + inset.map(v => Math.max(0, v) + "px").join(" ") + ")";
        }
        Object.assign(frame.style, {
          left: x + "px",
          top: y + "px",
          width: w + "px",
          height: h + "px",
          display: w && h ? "block" : "none",
          zIndex: String(1 + (r.layer ?? 0)),
          clipPath,
        });
        if (r.focused && document.activeElement !== frame) frame.focus({ preventScroll: true });
        if (!w || !h) frame.blur();
        return null;
      }
      case "event":
        return (
          this.events.shift() ||
          new Promise((resolve, reject) =>
            this.waiting.push({ resolve, reject }),
          )
        );
      case "load":
      case "html": {
        if (r.headers && Object.keys(r.headers).length)
          throw Error("An iframe cannot set request headers");
        this.url = r.url || r.base || "about:srcdoc";
        this.started = true;
        this.push("started", this.url);
        if (r.op === "html") {
          const base = document.createElement("base");
          if (r.base) base.href = r.base;
          frame.srcdoc = (r.base ? base.outerHTML : "") + r.html;
        } else {
          frame.removeAttribute("srcdoc");
          frame.src = r.url;
        }
        return null;
      }
      case "url":
        try {
          return win.location.href;
        } catch {
          return this.url;
        }
      case "title":
        return win.document.title;
      case "eval":
        return win.eval(r.source) ?? null;
      case "canGoBack":
      case "canGoForward":
        if (!win.navigation) throw Error("Navigation API unavailable");
        return win.navigation[r.op];
      case "print":
        win.print();
        return null;
      case "back":
        win.history.back();
        return null;
      case "forward":
        win.history.forward();
        return null;
      case "reload":
        win.location.reload();
        return null;
      case "stop":
        win.stop();
        return null;
      case "zoom":
        win.document.documentElement.style.zoom = String(r.factor);
        return null;
      default:
        throw Error("Operation unavailable in an iframe: " + r.op);
    }
  }
}
export async function invoke(input) {
  const r = JSON.parse(input);
  if (r.op === "create") {
    if (r.incognito || r.userAgent || r.navigationOrigins.length)
      throw Error("An iframe cannot enforce these options");
    if (!sessions.has(r.id)) sessions.set(r.id, new Browser(r));
    return "null";
  }
  const browser = sessions.get(r.id);
  if (!browser && r.op === "close") return "null";
  if (!browser) throw Error("WebView closed");
  return JSON.stringify(await browser.run(r));
}
