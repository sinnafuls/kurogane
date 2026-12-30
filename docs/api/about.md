# About

What is running, under which licence, and where its source is. Sign-in and the error format are in
[`auth.md`](auth.md).

| Request | Who | Success | Errors |
| --- | --- | --- | --- |
| `GET /about` | anyone signed in, API keys included | `200` `About` | `401` |

An `About` is `{version, commit, licence, source_url}`.

- `commit` is the 40 hex digits in `KUROGANE_COMMIT` when the panel was built, else null.
- `source_url` is Kurogane's repository, at `/tree/<commit>` when the commit is known.
- The AGPL (section 13) asks whoever runs a changed version to offer the source of that version to its users. Set
  `KUROGANE_SOURCE_URL`, or `--source-url` for `kurogane serve`, to its https address, and it replaces `source_url`.

The licences of what the builds include are beside the app: `/licenses.txt` for the web app, and
`/rust-licenses.txt` for the programs, which `tools/rust-licenses.sh` writes before a release build of the panel.
