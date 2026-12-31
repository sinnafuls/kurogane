"use strict";

// The page's settings, the servers it shows and its incidents, each saved by itself.
const byId = (id) => document.getElementById(id);
const problem = byId("problem");
const STATES = {
  investigating: "Investigating",
  identified: "Identified",
  watching: "Watching",
  resolved: "Resolved",
};
const when = new Intl.DateTimeFormat("en-GB", {
  dateStyle: "medium",
  timeStyle: "short",
});

/** The servers in the order shown, as the form has them: `{id, name, label}`. */
let chosen = [];
/** The incident that is updated, or an empty object for a new one. */
let editing = null;

const button = (text, label, onclick) =>
  element("button", { type: "button", "aria-label": label, onclick }, text);

/** Runs an action of a button, which cannot be pressed again until it is done. */
async function busy(control, action) {
  if (control.ariaDisabled === "true") return;
  control.ariaDisabled = "true";
  problem.textContent = "";
  try {
    await action();
  } catch (error) {
    problem.textContent = error.message;
  }
  control.ariaDisabled = null;
}

/** Puts each error beside its field, and the focus on the first. */
function show(fields, errors) {
  let first = null;
  for (const [name, id] of Object.entries(fields)) {
    const error = errors[name] ?? "";
    byId(`${id}-error`).textContent = error;
    byId(id).setAttribute("aria-invalid", String(Boolean(error)));
    if (error) first ??= byId(id);
  }
  first?.focus();
}

function drawServers(errors = {}) {
  const move = (from, to) => {
    const [server] = chosen.splice(from, 1);
    chosen.splice(to, 0, server);
    drawServers();
    byId("servers").children[to]?.querySelector("input").focus();
  };
  byId("servers").replaceChildren(
    ...chosen.map((server, at) => {
      const id = `label-${server.id}`;
      const input = element("input", {
        id,
        type: "text",
        maxLength: 64,
        autocomplete: "off",
        value: server.label,
        "aria-describedby": `${id}-error`,
        "aria-invalid": String(Boolean(errors[server.id])),
        oninput: () => (server.label = input.value),
      });
      const up = button("Up", `Move ${server.name} up`, () => move(at, at - 1));
      const down = button("Down", `Move ${server.name} down`, () =>
        move(at, at + 1),
      );
      up.disabled = at === 0;
      down.disabled = at === chosen.length - 1;
      return element(
        "li",
        null,
        element(
          "div",
          { className: "field" },
          element(
            "label",
            { htmlFor: id },
            "Label for ",
            element("bdi", { className: "name" }, server.name),
          ),
          input,
          element(
            "p",
            { className: "error", id: `${id}-error` },
            errors[server.id] ?? "",
          ),
        ),
        up,
        down,
        button("Remove", `Remove ${server.name}`, () => {
          chosen.splice(at, 1);
          drawServers();
          byId("search").focus();
        }),
      );
    }),
  );
  byId("no-servers").hidden = chosen.length > 0;
  byId("servers").querySelector('[aria-invalid="true"]')?.focus();
}

let asked = 0;
async function search() {
  const text = byId("search").value.trim();
  const turn = ++asked;
  if (!text) return byId("found").replaceChildren();
  try {
    const found = await panel.call("search", { search: text });
    // A later search has been asked for since.
    if (turn !== asked) return;
    const fresh = found.filter(
      (server) => !chosen.some((one) => one.id === server.id),
    );
    byId("found").replaceChildren(
      ...(fresh.length
        ? fresh.map((server) =>
            element(
              "li",
              null,
              element("bdi", { className: "name" }, server.name),
              button("Add", `Add ${server.name}`, () => {
                // The label starts empty: the name is not for the public.
                chosen.push({ ...server, label: "" });
                byId("search").value = "";
                byId("found").replaceChildren();
                drawServers();
                byId(`label-${server.id}`).focus();
              }),
            ),
          )
        : [
            element(
              "li",
              { className: "hint" },
              "No other server has such a name.",
            ),
          ]),
    );
  } catch (error) {
    problem.textContent = error.message;
  }
}

function row(incident) {
  const actions = element("div", { className: "actions" });
  const remove = button("Delete", `Delete ${incident.title}`, () => {
    // The page cannot open a dialog, so the question stands in place of the buttons.
    const before = [...actions.childNodes];
    const sure = button("Delete", `Delete ${incident.title} for good`, () =>
      busy(sure, async () => {
        await panel.call("remove_incident", { id: incident.id });
        if (editing?.id === incident.id) close();
        await load();
        byId("add").focus();
      }),
    );
    sure.className = "danger";
    const keep = button("Keep", `Keep ${incident.title}`, () => {
      actions.replaceChildren(...before);
      remove.focus();
    });
    actions.replaceChildren(element("span", null, "Delete it?"), sure, keep);
    keep.focus();
  });
  remove.className = "danger";
  actions.append(
    button("Add update", `Add an update to ${incident.title}`, () =>
      open(incident),
    ),
    remove,
  );
  return element(
    "li",
    null,
    element(
      "div",
      { className: "about" },
      element("strong", null, element("bdi", null, incident.title)),
      element("span", { className: "hint" }, ` · ${STATES[incident.state]}`),
      element("p", { className: "text" }, incident.updates[0]?.text ?? ""),
      element(
        "p",
        { className: "hint" },
        `Began ${when.format(new Date(incident.began_at))}`,
      ),
    ),
    actions,
  );
}

function drawIncidents(incidents) {
  byId("list").replaceChildren(...incidents.map(row));
  byId("no-incidents").hidden = incidents.length > 0;
}

function open(incident) {
  editing = incident ?? {};
  byId("editor-title").textContent = incident
    ? `Update ${incident.title}`
    : "New incident";
  byId("incident-name").value = incident?.title ?? "";
  byId("state").value = incident?.state ?? "investigating";
  byId("update").value = "";
  show({ title: "incident-name", text: "update" }, {});
  byId("editor").hidden = false;
  byId(incident ? "update" : "incident-name").focus();
}

function close() {
  editing = null;
  byId("editor").hidden = true;
}

/** Reads the panel again. What is being typed about the page and its servers stays. */
async function load(all = false) {
  const answer = await panel.call("load");
  if (all) {
    byId("on").checked = answer.on;
    byId("title").value = answer.title;
    byId("text").value = answer.text;
    byId("show_maintenance").checked = answer.show_maintenance;
    byId("indexed").checked = answer.indexed;
    chosen = answer.servers;
    drawServers();
  }
  drawIncidents(answer.incidents);
}

const save = () =>
  busy(byId("save"), async () => {
    byId("saved").textContent = "";
    const answer = await panel.call("save", {
      on: byId("on").checked,
      title: byId("title").value,
      text: byId("text").value,
      show_maintenance: byId("show_maintenance").checked,
      indexed: byId("indexed").checked,
    });
    show({ title: "title", text: "text" }, answer.errors ?? {});
    if (!answer.errors) byId("saved").textContent = "Saved.";
  });

const saveServers = () =>
  busy(byId("save-servers"), async () => {
    byId("servers-saved").textContent = "";
    const answer = await panel.call("servers", {
      servers: chosen.map(({ id, label }) => ({ id, label })),
    });
    drawServers(answer.errors ?? {});
    if (!answer.errors) byId("servers-saved").textContent = "Saved.";
  });

const post = () =>
  busy(byId("post"), async () => {
    if (!editing) return;
    const answer = await panel.call("incident", {
      id: editing.id,
      title: byId("incident-name").value,
      state: byId("state").value,
      text: byId("update").value,
    });
    show({ title: "incident-name", text: "update" }, answer.errors ?? {});
    if (!answer.errors) {
      close();
      await load();
      byId("add").focus();
    }
  });

byId("save").addEventListener("click", save);
byId("save-servers").addEventListener("click", saveServers);
byId("post").addEventListener("click", post);
byId("add").addEventListener("click", () => open());
byId("cancel").addEventListener("click", () => {
  close();
  byId("add").focus();
});
byId("search").addEventListener("input", search);
// A sandboxed frame may not submit forms, so the keys are handled here.
byId("editor").addEventListener("keydown", (event) => {
  if (event.key === "Escape") byId("cancel").click();
  if (
    event.key === "Enter" &&
    event.target.matches("input") &&
    !event.isComposing
  )
    post();
});
byId("title").addEventListener("keydown", (event) => {
  if (event.key === "Enter" && !event.isComposing) save();
});

panel.ready(async () => {
  fitHeight(byId("page"), 100000);
  try {
    await load(true);
    for (const id of ["settings", "chosen", "incidents"])
      byId(id).hidden = false;
  } catch (error) {
    problem.textContent = error.message;
  }
  byId("loading").hidden = true;
});
