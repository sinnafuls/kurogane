"use strict";

// What both pages say about amounts, and what their buttons do while they work.
const GIB = 1024 ** 3;
const gb = (bytes) => `${Math.round((bytes / GIB) * 100) / 100} GB`;
const cores = (percent) => {
  const count = percent / 100;
  return `${count} ${count === 1 ? "core" : "cores"}`;
};

const byId = (id) => document.getElementById(id);

const button = (text, label, onclick) =>
  element("button", { type: "button", "aria-label": label, onclick }, text);

/**
 * Runs an action of a button, which cannot be pressed again until it is done. What goes wrong is
 * said in `where`.
 */
async function busy(control, action, where = byId("problem")) {
  if (control.ariaDisabled === "true") return;
  control.ariaDisabled = "true";
  where.textContent = "";
  try {
    await action();
  } catch (error) {
    where.textContent = error.message;
  }
  control.ariaDisabled = null;
}

/** Puts each error beside its field, `prefix` before its name, and the focus on the first. */
function show(fields, errors, prefix = "") {
  let first = null;
  for (const name of fields) {
    const id = prefix + name;
    const error = errors[name] ?? "";
    byId(`${id}-error`).textContent = error;
    byId(id).setAttribute("aria-invalid", String(Boolean(error)));
    if (error) first ??= byId(id);
  }
  first?.focus();
}
