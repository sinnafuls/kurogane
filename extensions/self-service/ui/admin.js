"use strict";

// The admins' page: who has a budget, what of it is used, and setting and removing one.
const TOTALS = [
  ["memory", "memory_bytes", GIB],
  ["cpu", "cpu_percent", 100],
  ["disk", "disk_bytes", GIB],
];
const FIELDS = ["servers", "memory", "cpu", "disk", "node_ids"];

/** The nodes and groups that a budget can name. */
let choices = { nodes: [], groups: [] };
let entries = [];
/** Whose budget the form is about. */
let editing = null;

const boxes = (id, items, chosen) =>
  byId(id).replaceChildren(
    ...items.map((item) =>
      element(
        "label",
        { className: "check" },
        element("input", {
          type: "checkbox",
          value: item.id,
          checked: chosen.includes(item.id),
        }),
        element("bdi", null, item.name),
      ),
    ),
  );
const ticked = (id) =>
  [...byId(id).querySelectorAll("input:checked")].map((input) => input.value);

/** A field that "No limit" or "Every template" makes pointless cannot be used. */
function enable() {
  for (const [name] of TOTALS)
    byId(name).disabled = byId(`${name}_unlimited`).checked;
  for (const input of byId("groups").querySelectorAll("input"))
    input.disabled = byId("all_groups").checked;
}

function openForm(user, budget) {
  editing = user;
  byId("pick").hidden = true;
  byId("form-title").textContent = `Budget of ${user.username}`;
  byId("servers").value = budget?.servers ?? "";
  for (const [name, field, unit] of TOTALS) {
    const value = budget?.[field] ?? null;
    byId(name).value = value === null ? "" : String(value / unit);
    byId(`${name}_unlimited`).checked = budget !== undefined && value === null;
  }
  boxes("nodes", choices.nodes, budget?.node_ids ?? []);
  byId("all_groups").checked = budget?.group_ids === null;
  boxes("groups", choices.groups, budget?.group_ids ?? []);
  byId("root_installs").checked = budget?.root_installs ?? false;
  byId("may_delete").checked = budget?.may_delete ?? false;
  enable();
  show(FIELDS, {});
  byId("form-problem").textContent = "";
  byId("form").hidden = false;
  byId("servers").focus();
}

function close() {
  editing = null;
  byId("form").hidden = true;
  byId("pick").hidden = true;
  byId("add").focus();
}

const amount = (used, limit, said) =>
  limit === null ? `${said(used)}, no limit` : `${said(used)} of ${said(limit)}`;

function row({ user, budget, used }) {
  const actions = element("div", { className: "actions" });
  const remove = button(
    "Remove",
    `Remove the budget of ${user.username}`,
    () => {
      // The page cannot open a dialog, so the question stands in place of the buttons.
      const before = [...actions.childNodes];
      const sure = button(
        "Remove",
        `Remove the budget of ${user.username} now`,
        () =>
          busy(sure, async () => {
            await panel.call("remove", { user_id: user.id });
            if (editing?.id === user.id) close();
            byId("done").textContent =
              `${user.username} has no budget. Their servers stay.`;
            await load();
            byId("add").focus();
          }),
      );
      sure.className = "danger";
      const keep = button("Keep", `Keep the budget of ${user.username}`, () => {
        actions.replaceChildren(...before);
        remove.focus();
      });
      actions.replaceChildren(
        element("span", null, "Remove it? Their servers stay."),
        sure,
        keep,
      );
      keep.focus();
    },
  );
  remove.className = "danger";
  const change = button("Change", `Change the budget of ${user.username}`, () =>
    openForm(user, budget),
  );
  change.id = `change-${user.id}`;
  actions.append(change, remove);
  return element(
    "li",
    null,
    element(
      "div",
      { className: "about" },
      element("strong", null, element("bdi", null, user.username)),
      element(
        "p",
        { className: "hint" },
        [
          `Servers ${amount(used.servers, budget.servers, String)}`,
          `memory ${amount(used.memory_bytes, budget.memory_bytes, gb)}`,
          `processor ${amount(used.cpu_percent, budget.cpu_percent, cores)}`,
          `disk ${amount(used.disk_bytes, budget.disk_bytes, gb)}`,
        ].join(" · "),
      ),
    ),
    actions,
  );
}

async function load() {
  const answer = await panel.call("budgets");
  choices = answer.choices;
  entries = answer.budgets;
  byId("list").replaceChildren(...entries.map(row));
  byId("no-budgets").hidden = entries.length > 0;
}

let searching = false;
/** One search at a time, as a frame may only have a few calls open. */
async function search() {
  if (searching) return;
  searching = true;
  const asked = byId("search").value;
  try {
    const found = await panel.call("people", { search: asked.trim() });
    byId("found").replaceChildren(
      ...(found.length
        ? found.map((user) =>
            element(
              "li",
              null,
              element("bdi", { className: "name" }, user.username),
              button("Choose", `Choose ${user.username}`, () =>
                openForm(
                  user,
                  entries.find((one) => one.user.id === user.id)?.budget,
                ),
              ),
            ),
          )
        : [element("li", { className: "hint" }, "Nobody has such a name.")]),
    );
  } catch (error) {
    byId("problem").textContent = error.message;
  }
  searching = false;
  // More was typed in the meantime.
  if (byId("search").value !== asked) search();
}

const save = () =>
  busy(
    byId("save"),
    async () => {
      if (!editing) return;
      const form = {
        user_id: editing.id,
        servers: byId("servers").value,
        node_ids: ticked("nodes"),
        group_ids: byId("all_groups").checked ? null : ticked("groups"),
        root_installs: byId("root_installs").checked,
        may_delete: byId("may_delete").checked,
      };
      for (const [name] of TOTALS) {
        form[name] = byId(name).value;
        form[`${name}_unlimited`] = byId(`${name}_unlimited`).checked;
      }
      const answer = await panel.call("save", form);
      show(FIELDS, answer.errors ?? {});
      if (answer.errors) return;
      const { id, username } = editing;
      byId("done").textContent = `The budget of ${username} is saved.`;
      await load();
      close();
      byId(`change-${id}`)?.focus();
    },
    byId("form-problem"),
  );

byId("add").addEventListener("click", () => {
  byId("form").hidden = true;
  byId("pick").hidden = false;
  byId("search").value = "";
  byId("search").focus();
  search();
});
byId("search").addEventListener("input", search);
byId("cancel-pick").addEventListener("click", close);
byId("cancel").addEventListener("click", close);
byId("save").addEventListener("click", save);
byId("form").addEventListener("change", enable);
// A sandboxed frame may not submit forms, so the keys are handled here.
byId("form").addEventListener("keydown", (event) => {
  if (event.key === "Escape") close();
  if (
    event.key === "Enter" &&
    event.target.matches("input[type=text]") &&
    !event.isComposing
  )
    save();
});

panel.ready(async () => {
  fitHeight(byId("page"), 100000);
  try {
    await load();
    byId("budgets").hidden = false;
  } catch (error) {
    byId("problem").textContent = error.message;
  }
  byId("loading").hidden = true;
});
