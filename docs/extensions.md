# Extensions

An extension adds pages, buttons or automatic work to the panel without changing its code. It runs in a sandbox and can do
only what an admin approved when installing it.

## Installing an extension

You have to be an admin. Open **Extensions** in the panel's admin pages.

- **One that ships with the panel** is listed under *Ships with the panel*. Press **Install**.
- **One from somewhere else, or your own**, is a `.zip` file. Press **Install from a file** and choose it. A folder with the
  source is not enough: it has to be [built](#building) first.

Either way the panel first shows what the extension may do. Read that list, then press **Approve and install**. The panel does
not check who made a file, so install only what you trust with that access.

Installed extensions are on the same page, where you can switch one off, change its settings or remove it. To update one,
install the newer file, or press **Update** if it ships with the panel. Permissions that the new version adds are marked
before you approve it.

An extension that fails three times within 10 minutes is switched off, and the page shows its last error. If you need to
start the panel without any, set `KUROGANE_SAFE_MODE=true` in the `environment` of the `panel` service in `compose.yaml` and
run `docker compose up -d`.

## Writing an extension

The interface itself, with every request, limit and grant, is in [`api/extensions.md`](api/extensions.md). This is how to
build one and what to watch for. [`extensions/quick-commands`](../extensions/quick-commands) is a complete example. To start, follow the
[tutorial](extensions-tutorial.md), which goes through all of the code of a smaller one.

### Layout

```text
extensions/my-tool/
  Cargo.toml       # with an empty [workspace] table, and crate-type = ["cdylib"]
  Cargo.lock
  extension.json
  src/             # the module
  ui/              # the pages: plain HTML, CSS and JavaScript
```

The module can be written in any language that makes a core WebAssembly module without WASI. In Rust, keep the logic
behind a small trait for the host's one function, so that `cargo test` runs it without the panel, and keep the exports in
a file of their own that is built only for `wasm32`.

### Building

`tools/build-extensions.sh OUT_DIR` builds every folder of `extensions/` into `OUT_DIR/{folder}.zip`. The crate is named
after the folder. The same sources give the same bytes. It needs the target `wasm32-unknown-unknown`, which
`rust-toolchain.toml` names, and `python3`. `tools/check.sh extensions` formats, lints, tests and builds them.

The panel offers the packages of the folder in `KUROGANE_EXTENSIONS_DIR` to admins; the image sets it. A package built
elsewhere is uploaded on the Extensions page.

### The module checks who is calling

A grant limits the extension, not the person. **Anyone who can see a server can call your module**, with any method and
any input, whatever permission your tab asks for: that only decides who sees the page. So check before you change
anything that is stored, and before you give out anything that not everyone should read.

Every call carries `person`: `{"admin": boolean, "permissions": ["console.write", ...]}`, the caller's permissions on
that server. In a call from an admin page there is no server, `admin` is true and `permissions` is empty. In actions and
events `person` is null. Refuse when it is missing or null.

The panel checks a person's permission when you send a console line or change the power. It cannot know that a line you
stored for them today is run by someone else tomorrow. That is why Quick commands needs `console.write` to save a command
and not only to run it.

### Input, storage and links

- Do not take a command line from the page. Take an id and values, and build the line in the module.
- Refuse control characters and line breaks in values, limit their length, and check names so that one cannot become two
  arguments.
- There is no compare-and-set. Keep one key for each thing rather than a list in one key, so that two people who save at
  once do not overwrite each other. Stay well under the 100 host calls of a run when you read them all.
- Check an address both when it is saved and when it is opened: http, https or a path with one `/`, without backslashes,
  and every filled value URL-encoded.

### Console lines

With the grant `console.read` the manifest names how lines begin, and the module gets `console.phrase` for them. Choose a
beginning that a player cannot produce: chat starts with a name, but a name can be 32 characters of anything on Steam,
so a short phrase needs a second look in the module. [`extensions/console-doctor`](../extensions/console-doctor) does
this. Its rules are data in `rules.json`: to add one, write the rule there and its phrases, as `{rule id}.{number}`,
into `extension.json`; `cargo test` checks that the two agree.

### The pages

- The frame is sandboxed with an origin of its own: no inline scripts, no network, no storage, no form submission and no
  dialogs. Handle Enter yourself and put a question where the button was.
- Take the port only from `window.parent`, and answer `{ready: true}`.
- Take the port only from a message whose `source` is `parent`: other frames of the page can post to yours.
- `server` in the first message is only `{id}`. Ask your module for the rest.
- `tokens` maps CSS variable names such as `--surface` to colours. Set them on the root, use no colours of your own, and
  follow the `theme` event.
- Put saved and received text in with `textContent`, never `innerHTML`.
- Under the console there are at most 160 px: ask for your height with `resize`, and keep messages in view.
- Check the pages with the keyboard, at 390 px wide and in both themes.
