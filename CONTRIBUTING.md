# Contributing

Bug reports, fixes and game templates are welcome. For anything larger than a fix, open an issue first, so that you
don't build something that won't be merged.

Report security problems privately, as [SECURITY.md](SECURITY.md) says, never in an issue.

## Set up

You need Rust and Node in the versions that `rust-toolchain.toml` and `web/package.json` name, pnpm, PostgreSQL 18 and
Docker. The panel runs on Linux; on Windows, use WSL.

[Development](README.md#development) in the README lists the settings and the scripts. How the panel and its nodes talk
is in [`docs/nodes.md`](docs/nodes.md), what each endpoint does is in [`docs/api`](docs/api), and extensions have
[a guide of their own](docs/extensions.md).

## Before you open a pull request

- Run the checks for what you changed, such as `tools/check.sh fmt clippy test` or `tools/check.sh svelte prettier`.
  CI runs all of them.
- Add a test that fails without your change. Don't skip, loosen or delete a test to make it pass.
- If you change the API, change its page in `docs/api` too, and run `tools/check-api.sh`.
- A database change is a new file in `migrations/`. Files that were part of a release are never edited.
- Keep each commit to one change, with a message that says what it does: "Refuse a port below 1024".
- Name every action and image in `.github` and `deploy` by its hash, as the others are.

## Rules for the code

- Text from players, consoles, files, eggs and extensions is untrusted, whoever's server it comes from.
- An endpoint checks the caller's permission on that server, and has an entry in the permission test
  (`crates/kurogane/tests/api/matrix.rs`).
- Pages work at 390 px, with the keyboard, and in the light and dark themes. Colours come from
  `web/src/lib/styles/tokens.css`.
- A new dependency needs a licence that `deny.toml` or `tools/check-licenses.mjs` allows.

## Licence

Your contribution is licensed under [AGPL-3.0-only](LICENSE), like the rest. Only send what you wrote or may pass on
under it, and credit adapted code in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
