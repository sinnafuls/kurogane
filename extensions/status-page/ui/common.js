"use strict";

// The panel's side of the frame: the port it hands over, its tokens, and calls over the port.
const panel = (() => {
  let port = null;
  let next = 1;
  const waiting = new Map();

  function paint({ theme, tokens }) {
    const root = document.documentElement;
    root.style.colorScheme = theme === "light" ? "light" : "dark";
    for (const [name, value] of Object.entries(tokens || {})) {
      if (name.startsWith("--")) root.style.setProperty(name, value);
    }
  }

  function receive({ data }) {
    if (data.event === "theme") return paint(data);
    const call = waiting.get(data.id);
    if (!call) return;
    waiting.delete(data.id);
    if (data.error) call.reject(new Error(data.error.message));
    else call.resolve(data.ok);
  }

  function request(method, params) {
    return new Promise((resolve, reject) => {
      const id = next++;
      waiting.set(id, { resolve, reject });
      port.postMessage({ id, method, params });
    });
  }

  /** Runs `start` with what the panel says about the page, once the panel is there. */
  function ready(start) {
    window.addEventListener("message", (event) => {
      if (port || event.source !== window.parent) return;
      if (event.data?.kurogane !== 1 || !event.ports[0]) return;
      port = event.ports[0];
      port.onmessage = receive;
      paint(event.data);
      port.postMessage({ ready: true });
      start(event.data);
    });
  }

  return {
    ready,
    request,
    call: (method, input) => request("call", { method, input: input ?? {} }),
  };
})();

/** An element with properties and children. Text only ever goes in as text. */
function element(tag, properties, ...children) {
  const made = document.createElement(tag);
  for (const [name, value] of Object.entries(properties || {})) {
    if (name.startsWith("on")) made.addEventListener(name.slice(2), value);
    else if (name.includes("-")) made.setAttribute(name, value);
    else made[name] = value;
  }
  made.append(...children.filter((child) => child !== null));
  return made;
}

/** Tells the panel how tall the page is, whenever that changes. */
function fitHeight(content, most) {
  let last = -1;
  new ResizeObserver(() => {
    const height = Math.min(
      Math.ceil(content.getBoundingClientRect().height),
      most,
    );
    if (height === last) return;
    last = height;
    panel.request("resize", { height }).catch(() => {});
  }).observe(content);
}
