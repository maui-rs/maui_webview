// Installed in the page realm, once per trusted document.
function installMauiChannels(names, forwardConsole, send) {
  const origin = window.origin;
  const pending = new Map();
  const installed = new Set();
  const documentId = Array.from(crypto.getRandomValues(new Uint32Array(4))).join(".");
  let serial = 0;
  function settle(key, success, value) {
    const request = pending.get(key);
    if (!request) return false;
    clearTimeout(request.timeout);
    pending.delete(key);
    if (success) request.resolve(value);
    else request.reject(new Error(String(value)));
    return true;
  }
  function configure(name, enabled) {
    if (!enabled) {
      if (!installed.delete(name)) return false;
      for (const [key, entry] of pending)
        if (entry.name === name) settle(key, false, "Channel removed");
      return delete window[name];
    }
    if (installed.has(name)) return true;
    if (name in window) return false;
    function post(message, request) {
      if (!installed.has(name)) throw Error("Channel removed");
      send("message", { name, message, origin, request });
    }
    Object.defineProperty(window, name, {
      configurable: true,
      value: {
        postMessage: (message) => post(message),
        call: (message) => new Promise((resolve, reject) => {
          if (pending.size >= 128) throw Error("Too many pending calls");
          const key = documentId + "." + ++serial;
          const timeout = setTimeout(() => settle(key, false, "Call timed out"), 30000);
          pending.set(key, { name, resolve, reject, timeout });
          try { post(message, key); }
          catch (error) { settle(key, false, error); }
        }),
      },
    });
    installed.add(name);
    return true;
  }
  Object.defineProperty(window, "__mauiChannels", { value: { settle, configure } });
  addEventListener("pagehide", () => {
    for (const key of pending.keys()) settle(key, false, "Document closed");
  });
  for (const name of names) configure(name, true);
  if (forwardConsole) {
    for (const level of ["log", "info", "warn", "error", "debug"]) {
      const original = console[level].bind(console);
      console[level] = (...args) => {
        original(...args);
        send("console", { level, message: args.map(String).join(" ") });
      };
    }
  }
}
