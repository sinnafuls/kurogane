# Tutorial: the Votifier tester

[`extensions/votifier-tester`](../extensions/votifier-tester) is a whole extension that is small enough to read in one
sitting: a tab on a server's page where someone types a token and a player name, presses Send, and reads whether
NuVotifier took the vote. This walks through all of it. The rules it follows are in
[Writing an extension](extensions.md), the interface in [`api/extensions.md`](api/extensions.md).

An extension has three parts. The **manifest** says what it is and what it may do. The **module** is WebAssembly that
runs in the panel and is the only part that can ask the panel for anything. The **page** is HTML in a sandboxed frame,
which can only talk to the module.

```text
page (ui/)  --call-->  module (server.wasm)  --host call-->  panel  -->  node  -->  the game server
```

## The manifest: `extension.json`

```json
{
  "api": 1,
  "id": "votifier-tester",
  "name": "Votifier tester",
  "version": "1.0.0",
  "description": "Send a test vote to NuVotifier and see whether it arrives.",
  "author": "Kurogane",
  "licence": "AGPL-3.0-only",
  "grants": ["server.read", "server.votifier"],
  "slots": [
    { "slot": "server.tab", "page": "ui/tester.html", "title": "Votifier tester", "permission": "console.write" }
  ]
}
```

- `id` is also the folder's name and must stay the same across versions.
- `grants` is what an admin approves at installation. `server.votifier` allows the host call `votifier.test`.
  `server.read` puts the server's ports into each request.
- `slots` says where pages appear. `server.tab` is a tab of each server. `permission` hides the tab from people who
  cannot use the console. It hides the page and nothing more, which matters below.

## The crate: `Cargo.toml`

```toml
# The module of the extension. It is not part of the panel's workspace, and has its own lock file.
[workspace]

[package]
name = "votifier-tester"
version = "1.0.0"
edition = "2024"
license = "AGPL-3.0-only"
publish = false

[lib]
crate-type = ["cdylib"]

[dependencies]
serde = { version = "1.0.230", features = ["derive"] }
serde_json = "1.0.157"

[lints.clippy]
all = { level = "warn", priority = -1 }
unwrap_used = "warn"

[profile.release]
opt-level = "z"
lto = true
codegen-units = 1
panic = "abort"
strip = true
```

The empty `[workspace]` keeps it out of the panel's workspace, so it has its own `Cargo.lock`. `cdylib` makes a `.wasm`
file. `panic = "abort"` and the size settings keep that file small.

## The module: `src/lib.rs`

The panel offers one function to ask it for things. The module sees it as a trait, so that tests can stand in for the
panel:

```rust
#[cfg(test)]
mod tests;
#[cfg(target_arch = "wasm32")]
mod wasm;

use serde_json::{Value, json};

/// The panel, seen from the module: one `kurogane_v1.call`.
pub trait Host {
    /// The value of `ok`, or the message of `error`.
    fn call(&mut self, request: Value) -> Result<Value, String>;
}
```

`answer` takes a request as JSON and returns `{"ok": value}` or `{"error": "text for the person"}`:

```rust
/// Answers one request: the whole of `handle`.
pub fn answer(request: &[u8], host: &mut dyn Host) -> Vec<u8> {
    let request: Value = serde_json::from_slice(request).unwrap_or_default();
    let answer = match run(&request, host) {
        Ok(ok) => json!({ "ok": ok }),
        Err(error) => json!({ "error": error }),
    };
    answer.to_string().into_bytes()
}
```

`run` first checks who is calling. **Anyone who can see the server can call your module**, with any method and input,
so the tab's `permission` protects nothing. `person` is what the panel knows about the caller.

Then there are two methods, which this extension makes up itself. `ports` takes the server's TCP ports out of the
request, for the page's list. `send` hands what was typed to the panel. The module does not check the port, the name or
the service: the panel does, again, for every extension, and its message reaches the person as it is. The token goes straight through and is stored nowhere.

```rust
fn run(request: &Value, host: &mut dyn Host) -> Result<Value, String> {
    // Anyone who sees the server can call this, whatever the tab asks for.
    let may_vote = request["person"]["permissions"]
        .as_array()
        .is_some_and(|list| list.iter().any(|one| one == "console.write"));
    if !may_vote {
        return Err("You need the permission to use the console of this server.".into());
    }
    match request["method"].as_str() {
        // The ports that a vote can be sent to.
        Some("ports") => {
            let ports: Vec<&Value> = request["server"]["ports"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|port| port["protocol"] == "tcp")
                .map(|port| &port["port"])
                .collect();
            Ok(json!(ports))
        }
        // The panel checks the port, the name and the service, and says what is wrong.
        Some("send") => {
            let input = &request["input"];
            host.call(json!({
                "call": "votifier.test",
                "port": input["port"],
                "token": input["token"],
                "username": input["username"],
                "service": input["service"],
            }))
        }
        _ => Err("Votifier tester has no such method.".into()),
    }
}
```

The panel also checks that the person has `console.write`, records the vote in the audit log as theirs (without the
token), and has the node deliver it to the server's container. The extension cannot name an address: only one of the
server's own ports.

## The exports: `src/wasm.rs`

This is the whole contract with the engine, the same in every Rust extension: copy it. The panel calls `alloc` to get
room for the request, writes it there, and calls `handle`, which returns where the answer is as `ptr << 32 | len`.
`kurogane_v1.call` is the one import, for host calls. Nothing is freed, since every run has a new instance.

```rust
//! What the panel sees: `memory`, `alloc`, `handle`, and the one import.

use serde_json::Value;

#[link(wasm_import_module = "kurogane_v1")]
unsafe extern "C" {
    #[link_name = "call"]
    fn host_call(ptr: u32, len: u32) -> u64;
}

/// Space for the panel to write into. Each run has a new instance, so nothing is freed.
#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: u32) -> u32 {
    Vec::<u8>::with_capacity(len as usize).leak().as_mut_ptr() as u32
}

/// The bytes at `ptr`. They have to be `len` initialised bytes that stay as they are.
unsafe fn bytes<'a>(ptr: u32, len: u32) -> &'a [u8] {
    if len == 0 {
        return &[];
    }
    // SAFETY: the caller's promise.
    unsafe { std::slice::from_raw_parts(ptr as *const u8, len as usize) }
}

/// `ptr << 32 | len` of bytes that stay until the instance is gone.
fn give(bytes: Vec<u8>) -> u64 {
    let bytes = bytes.leak();
    (bytes.as_ptr() as u64) << 32 | bytes.len() as u64
}

struct Panel;

impl crate::Host for Panel {
    fn call(&mut self, request: Value) -> Result<Value, String> {
        let request = request.to_string().into_bytes();
        // SAFETY: the panel reads `len` bytes at `ptr`, which live for the whole call.
        let answer = unsafe { host_call(request.as_ptr() as u32, request.len() as u32) };
        // SAFETY: the panel wrote its answer into space it took with `alloc`.
        let answer = unsafe { bytes((answer >> 32) as u32, answer as u32) };
        let mut answer: Value =
            serde_json::from_slice(answer).map_err(|_| "The panel's answer could not be read.")?;
        match answer.get("error") {
            Some(error) => Err(error["message"]
                .as_str()
                .unwrap_or("The panel refused.")
                .to_owned()),
            None => Ok(answer["ok"].take()),
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn handle(ptr: u32, len: u32) -> u64 {
    // SAFETY: the panel wrote the request into space it took with `alloc`.
    let request = unsafe { bytes(ptr, len) };
    give(crate::answer(request, &mut Panel))
}
```

It is compiled only for `wasm32`, so `cargo test` on your machine never sees it.

## The tests: `src/tests.rs`

`Fake` stands in for the panel and notes what it was asked. No panel, node or game server is needed:

```rust
use super::*;

#[derive(Default)]
struct Fake {
    asked: Vec<Value>,
}

impl Host for Fake {
    fn call(&mut self, request: Value) -> Result<Value, String> {
        self.asked.push(request);
        Ok(Value::Null)
    }
}

fn call(fake: &mut Fake, may: &[&str], method: &str, input: Value) -> Value {
    let request = json!({
        "kind": "call", "method": method, "input": input,
        "person": { "admin": false, "permissions": may },
        "server": { "id": "s", "ports": [
            { "port": 8192, "protocol": "tcp", "primary": false },
            { "port": 8192, "protocol": "udp", "primary": false },
        ] },
    });
    serde_json::from_slice(&answer(request.to_string().as_bytes(), fake)).expect("JSON")
}

#[test]
fn a_vote_is_passed_to_the_panel_as_it_was_typed() {
    let mut fake = Fake::default();
    let write = ["console.write"];
    assert_eq!(
        call(&mut fake, &write, "ports", json!({})),
        json!({ "ok": [8192] })
    );
    let input = json!({ "port": 8192, "token": "t", "username": "Steve", "service": "Test" });
    assert_eq!(
        call(&mut fake, &write, "send", input),
        json!({ "ok": null })
    );
    assert_eq!(
        fake.asked,
        [json!({ "call": "votifier.test", "port": 8192, "token": "t",
                    "username": "Steve", "service": "Test" })]
    );
}

#[test]
fn nobody_votes_without_the_console() {
    let mut fake = Fake::default();
    let refused = call(&mut fake, &["console.read"], "send", json!({}));
    assert!(refused["error"].is_string(), "{refused}");
    assert!(fake.asked.is_empty());
}
```

Run them with `cargo test --manifest-path extensions/votifier-tester/Cargo.toml`.

## The page: `ui/tester.html`

```html
<!doctype html>
<html lang="en">
	<head>
		<meta charset="utf-8" />
		<meta name="viewport" content="width=device-width, initial-scale=1" />
		<title>Votifier tester</title>
		<link rel="stylesheet" href="frame.css" />
	</head>
	<body>
		<main class="page" id="page">
			<section class="panel" aria-labelledby="heading">
				<div class="editor">
					<h2 id="heading">Send a test vote</h2>
					<p class="hint">The server may give the player a real reward for it.</p>
					<div>
						<label for="port">Votifier port</label>
						<select id="port"></select>
					</div>
					<div>
						<label for="token">Token</label>
						<input id="token" type="password" class="mono" maxlength="512" autocomplete="off" aria-describedby="token-hint" />
						<p class="hint" id="token-hint">The default token in NuVotifier's config.yml. It is not stored.</p>
					</div>
					<div>
						<label for="username">Player name</label>
						<input id="username" type="text" maxlength="16" autocomplete="off" spellcheck="false" autocapitalize="off" />
					</div>
					<div>
						<label for="service">Service</label>
						<input id="service" type="text" maxlength="64" value="Kurogane test" autocomplete="off" />
					</div>
					<div class="actions">
						<button type="button" class="primary" id="send">Send</button>
					</div>
					<p id="result" role="status"></p>
				</div>
			</section>
		</main>
		<script src="common.js"></script>
		<script src="tester.js"></script>
	</body>
</html>
```

Everything is a file of its own: the frame's policy refuses inline scripts and styles. There is no `<form>`, because a
sandboxed frame may not submit one. Each input has a `<label>`, the token is a password field, and `role="status"` makes
a screen reader say the result.

## The page's side of the panel: `ui/common.js`

The same file as in the other bundled extensions. It receives a `MessagePort` from the panel and wraps it.

```js
// The panel's side of the frame: the port it hands over, its tokens, and calls over the port.
const panel = (() => {
	let port = null;
	let next = 1;
	const waiting = new Map();

	function paint({ theme, tokens }) {
		const root = document.documentElement;
		root.style.colorScheme = theme === 'light' ? 'light' : 'dark';
		for (const [name, value] of Object.entries(tokens || {})) {
			if (name.startsWith('--')) root.style.setProperty(name, value);
		}
	}

	function receive({ data }) {
		if (data.event === 'theme') return paint(data);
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
		window.addEventListener('message', (event) => {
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
		call: (method, input) => request('call', { method, input: input ?? {} })
	};
})();
```

- `ready` waits for the panel's first message. It takes the port only from `window.parent`, answers `{ready: true}`, and
  applies the theme.
- `request` sends `{id, method, params}` and resolves when the answer with that `id` arrives. `call` is the method that
  reaches your module.

```js
/** An element with properties and children. Text only ever goes in as text. */
function element(tag, properties, ...children) {
	const made = document.createElement(tag);
	for (const [name, value] of Object.entries(properties || {})) {
		if (name.startsWith('on')) made.addEventListener(name.slice(2), value);
		else if (name.includes('-')) made.setAttribute(name, value);
		else made[name] = value;
	}
	made.append(...children.filter((child) => child !== null));
	return made;
}

/** Tells the panel how tall the page is, whenever that changes. */
function fitHeight(content, most) {
	let last = -1;
	new ResizeObserver(() => {
		const height = Math.min(Math.ceil(content.getBoundingClientRect().height), most);
		if (height === last) return;
		last = height;
		panel.request('resize', { height }).catch(() => {});
	}).observe(content);
}
```

`element` builds nodes without ever parsing HTML, and `fitHeight` tells the panel how tall the page is.

## What the page does: `ui/tester.js`

```js
'use strict';

const byId = (id) => document.getElementById(id);
const send = byId('send');
const result = byId('result');

function say(text, failed) {
	result.textContent = text;
	result.className = failed ? 'error' : '';
}

async function vote() {
	// Once at a time. Not `disabled`, which would take the keyboard's focus away.
	if (send.ariaDisabled === 'true') return;
	send.ariaDisabled = 'true';
	say('Sending…');
	try {
		await panel.call('send', {
			port: Number(byId('port').value),
			token: byId('token').value.trim(),
			username: byId('username').value,
			service: byId('service').value
		});
		say('The server accepted the vote.');
	} catch (error) {
		say(error.message, true);
	} finally {
		send.ariaDisabled = null;
	}
}

send.addEventListener('click', vote);
// A sandboxed frame may not submit forms, so Enter is handled here.
byId('page').addEventListener('keydown', (event) => {
	if (event.key === 'Enter' && event.target.matches('input') && !event.isComposing) vote();
});

panel.ready(async () => {
	fitHeight(byId('page'), 100000);
	try {
		const ports = await panel.call('ports');
		byId('port').replaceChildren(
			...ports.map((port) => element('option', { value: port, textContent: port }))
		);
		// NuVotifier's usual port, when the server has it.
		if (ports.includes(8192)) byId('port').value = '8192';
	} catch (error) {
		say(error.message, true);
	}
});
```

`panel.ready` asks the module for the ports and fills the list. `vote` calls `send`, and shows the answer with
`textContent`, so that nothing a game server says is ever read as HTML. A rejected call carries the panel's words, such
as "The server is not running."

## The styles: `ui/frame.css`

Also shared and copied. It uses only the panel's colour variables (`--surface`, `--text`, `--border` and so on), which
`common.js` puts on the root, so the page follows the light and dark theme without colours of its own.

## Building and installing

`tools/build-extensions.sh OUT_DIR` puts the manifest, the built module as `server.wasm` and `ui/` into
`OUT_DIR/votifier-tester.zip`. Upload that on the panel's Extensions page and approve the grants, then open a server and
its Votifier tester tab. To start your own, copy the folder, change `id`, `name` and the crate's name, and replace
`run` and the page.
