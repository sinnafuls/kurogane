"use strict";

// The person's page: what is used and left of the budget, their servers, and making one.
const LIMITS = ["memory", "cpu", "disk"];
const FIELDS = ["name", "template_id", "node_id", ...LIMITS];

/** What may be chosen, once it was asked for. */
let options = null;
/** The `Idempotency-Key` of the form as it is, so that a repeat makes nothing new. */
let key = "";

const newKey = () =>
  [...crypto.getRandomValues(new Uint8Array(16))]
    .map((byte) => byte.toString(16).padStart(2, "0"))
    .join("");

const open = (id) => panel.request("open", { url: `/servers/${id}` });

function total(name, used, limit, said) {
  const left =
    limit === null
      ? `${said(used)} used, no limit`
      : `${said(used)} of ${said(limit)} used, ${said(Math.max(0, limit - used))} left`;
  return element(
    "li",
    null,
    element(
      "div",
      { className: "about" },
      element("strong", null, name),
      element("p", { className: "text" }, left),
    ),
    limit === null
      ? null
      : element("progress", {
          max: Math.max(limit, 1),
          value: Math.min(used, limit),
          "aria-label": `${name} used`,
        }),
  );
}

/** The editor of one server's limits, in place of its buttons. Only what changes is sent. */
function resize(server, row, opener) {
  const before = {
    memory: String(server.limits.memory_bytes / GIB),
    cpu: String(server.limits.cpu_percent / 100),
    disk: String(server.limits.disk_bytes / GIB),
  };
  const prefix = `${server.id}-`;
  const labels = {
    memory: "Memory in GB",
    cpu: "Processor cores",
    disk: "Disk space in GB",
  };
  const fields = LIMITS.map((name) =>
    element(
      "div",
      null,
      element("label", { htmlFor: prefix + name }, labels[name]),
      element("input", {
        id: prefix + name,
        type: "text",
        inputMode: "decimal",
        autocomplete: "off",
        value: before[name],
        "aria-describedby": `${prefix}${name}-error`,
      }),
      element("p", { className: "error", id: `${prefix}${name}-error` }),
    ),
  );
  const wrong = element("p", { className: "error", role: "alert" });
  const close = () => {
    editor.remove();
    opener.hidden = false;
    opener.focus();
  };
  const save = button("Save", `Save the limits of ${server.name}`, () =>
    busy(
      save,
      async () => {
        const changed = { id: server.id };
        for (const name of LIMITS) {
          const value = byId(prefix + name).value;
          if (value !== before[name]) changed[name] = value;
        }
        const answer = await panel.call("resize", changed);
        show(LIMITS, answer.errors ?? {}, prefix);
        if (answer.errors) return;
        byId("done").textContent = `The limits of ${server.name} are changed.`;
        await load();
        byId(`resize-${server.id}`)?.focus();
      },
      wrong,
    ),
  );
  save.className = "primary";
  const editor = element(
    "div",
    {
      className: "editor wide",
      onkeydown: (event) => {
        if (event.key === "Escape") close();
        if (event.key === "Enter" && event.target.matches("input")) save.click();
      },
    },
    element("div", { className: "pair" }, ...fields),
    wrong,
    element(
      "div",
      { className: "actions" },
      save,
      button("Cancel", `Keep the limits of ${server.name}`, close),
    ),
  );
  opener.hidden = true;
  row.append(editor);
  byId(`${prefix}memory`).focus();
}

/** The question before a server goes: its name is typed, as for admins. */
function remove(server, row, opener) {
  const id = `${server.id}-confirm`;
  const input = element("input", {
    id,
    type: "text",
    autocomplete: "off",
    spellcheck: false,
  });
  const wrong = element("p", { className: "error", role: "alert" });
  const close = () => {
    editor.remove();
    opener.hidden = false;
    opener.focus();
  };
  const sure = button("Delete", `Delete ${server.name} for good`, () =>
    busy(
      sure,
      async () => {
        await panel.call("delete", { id: server.id, name: input.value });
        byId("done").textContent = `${server.name} is being deleted.`;
        await load();
        byId("add").focus();
      },
      wrong,
    ),
  );
  sure.className = "danger";
  const editor = element(
    "div",
    {
      className: "editor wide",
      onkeydown: (event) => {
        if (event.key === "Escape") close();
        if (event.key === "Enter" && event.target === input) sure.click();
      },
    },
    element(
      "div",
      null,
      element(
        "label",
        { htmlFor: id },
        "Its files and backups go with it. Type ",
        element("bdi", { className: "name" }, server.name),
        " to delete it.",
      ),
      input,
    ),
    wrong,
    element(
      "div",
      { className: "actions" },
      sure,
      button("Cancel", `Keep ${server.name}`, close),
    ),
  );
  opener.hidden = true;
  row.append(editor);
  input.focus();
}

function serverRow(server) {
  const actions = element("div", { className: "actions" });
  const row = element(
    "li",
    null,
    element(
      "div",
      { className: "about" },
      element("strong", null, element("bdi", null, server.name)),
      element("span", { className: "hint" }, ` · ${server.state}`),
      element(
        "p",
        { className: "hint" },
        [
          `${gb(server.limits.memory_bytes)} memory`,
          cores(server.limits.cpu_percent),
          server.disk_used_bytes === null
            ? `${gb(server.limits.disk_bytes)} disk`
            : `${gb(server.disk_used_bytes)} of ${gb(server.limits.disk_bytes)} disk used`,
        ].join(" · "),
      ),
    ),
    actions,
  );
  const change = button("Resize", `Resize ${server.name}`, () =>
    resize(server, row, actions),
  );
  change.id = `resize-${server.id}`;
  actions.append(
    button("Open", `Open ${server.name}`, () => open(server.id)),
    change,
  );
  if (server.may_delete) {
    const gone = button("Delete", `Delete ${server.name}`, () =>
      remove(server, row, actions),
    );
    gone.className = "danger";
    actions.append(gone);
  }
  return row;
}

async function load() {
  const { budget, used, servers } = await panel.call("mine");
  byId("none").hidden = budget !== null;
  byId("budget").hidden = byId("own").hidden = budget === null;
  if (!budget) return;
  byId("totals").replaceChildren(
    total("Servers", used.servers, budget.servers, String),
    total("Memory", used.memory_bytes, budget.memory_bytes, gb),
    total("Processor", used.cpu_percent, budget.cpu_percent, cores),
    total("Disk space", used.disk_bytes, budget.disk_bytes, gb),
  );
  byId("servers").replaceChildren(...servers.map(serverRow));
  byId("no-servers").hidden = servers.length > 0;
}

const option = (value, text) => element("option", { value }, text);

/** One field of a template's variable, by its rules. */
function variable(one) {
  const id = `variable-${one.key}`;
  const describedby = one.description ? `${id}-hint` : "";
  const hint = one.description
    ? element("p", { className: "hint", id: describedby }, one.description)
    : null;
  const rules = one.rules;
  if (rules.type === "boolean") {
    const [yes, no] = rules.digits ? ["1", "0"] : ["true", "false"];
    const box = element("input", {
      id,
      type: "checkbox",
      checked: one.default === yes,
      "aria-describedby": describedby,
    });
    box.read = () => (box.checked ? yes : no);
    return element(
      "div",
      null,
      element("label", { className: "check" }, box, one.label),
      hint,
    );
  }
  const input =
    rules.type === "choice"
      ? element(
          "select",
          { id, "aria-describedby": describedby },
          ...rules.options.map((value) => option(value, value)),
        )
      : element("input", {
          id,
          type: "text",
          autocomplete: "off",
          "aria-describedby": describedby,
        });
  input.value = one.default;
  input.read = () => input.value;
  return element(
    "div",
    null,
    element("label", { htmlFor: id }, one.label),
    input,
    hint,
  );
}

const group = () => options.groups[byId("group").selectedIndex];
const template = () => group()?.templates[byId("template_id").selectedIndex];

function drawTemplate() {
  const chosen = template();
  byId("about").textContent = chosen?.description ?? "";
  const images = chosen?.images ?? [];
  byId("image").replaceChildren(
    ...images.map((image) => option(image.image, image.label)),
  );
  byId("image-field").hidden = images.length < 2;
  byId("variables").replaceChildren(
    ...(chosen?.variables ?? []).map(variable),
  );
}

function drawGroup() {
  byId("template_id").replaceChildren(
    ...(group()?.templates ?? []).map((one) => option(one.id, one.name)),
  );
  drawTemplate();
}

async function openForm() {
  options = await panel.call("options");
  byId("group").replaceChildren(
    ...options.groups.map((one) => option(one.id ?? "", one.name)),
  );
  byId("node_id").replaceChildren(
    ...options.nodes.map((node) => option(node.id, node.name)),
  );
  for (const id of ["name", ...LIMITS]) byId(id).value = "";
  drawGroup();
  show(FIELDS, {});
  byId("form-problem").textContent = "";
  key = newKey();
  byId("form").hidden = false;
  byId("name").focus();
}

function closeForm() {
  byId("form").hidden = true;
  byId("add").focus();
}

const create = () =>
  busy(
    byId("create"),
    async () => {
      // Only what was changed; the template fills in the rest.
      const variables = {};
      for (const one of template()?.variables ?? []) {
        const value = byId(`variable-${one.key}`).read();
        if (value !== one.default) variables[one.key] = value;
      }
      const form = { key, variables, image: byId("image").value };
      for (const id of FIELDS) form[id] = byId(id).value;
      const answer = await panel.call("create", form);
      show(FIELDS, answer.errors ?? {});
      if (answer.errors) return;
      byId("done").textContent = `${form.name} is being installed.`;
      await load();
      closeForm();
    },
    byId("form-problem"),
  );

byId("add").addEventListener("click", () => busy(byId("add"), openForm));
byId("cancel").addEventListener("click", closeForm);
byId("create").addEventListener("click", create);
byId("group").addEventListener("change", drawGroup);
byId("template_id").addEventListener("change", drawTemplate);
// A changed form is another request.
byId("form").addEventListener("input", () => (key = newKey()));
// A sandboxed frame may not submit forms, so the keys are handled here.
byId("form").addEventListener("keydown", (event) => {
  if (event.key === "Escape") closeForm();
  if (
    event.key === "Enter" &&
    event.target.matches("input") &&
    !event.isComposing
  )
    create();
});

panel.ready(async () => {
  fitHeight(byId("page"), 100000);
  try {
    await load();
  } catch (error) {
    byId("problem").textContent = error.message;
  }
  byId("loading").hidden = true;
});
