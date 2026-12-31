# Git deploy

Links a folder of a server to a branch of a repository, and brings it up to date by a click or a push. The panel does the
work and holds the keys; the bundled extension `git-deploy` is the page. Changes are in [`changes.md`](changes.md), extensions
in [`extensions.md`](extensions.md).

## A link

`{id, url, branch, folder, subfolder, on_push, after, public_key, host_key, host_confirmed, commit, deployed_at, waiting, problem}`. At most 5 for a server,
and no folder may be inside another link's.

- `url` is `https://host/path` for a public repository, or `ssh://git@host/path` or `git@host:path` with a deploy key. No
  password or token in it, and no `%`, `?` or `#`. Only port 443 for `https` and 22 or 443 for `ssh`.
- **The address has to be public**, checked on the address connected to, on every connection. Redirects are not followed.
- **The key** is an Ed25519 pair that the panel makes for each `ssh` link. Only `public_key` is ever given out, with the advice to
  add it as a deploy key without write access. The private one is stored encrypted, bound to the link. It goes to no node,
  no file of the server, no extension, log or answer. The panel only ever fetches.
- **The host's key** is read when the link is made and its fingerprint shown as `host_key`. Nothing is fetched until the
  person confirms it. Another key later stops the link with a `problem` until someone confirms again.
- `folder` is where the files go, empty for the server's whole folder. `subfolder` is the part of the repository, empty for all.
- `on_push` is `nothing` (the default), `check` (look for what is new and show it) or `deploy`.
- `after` is `null`, `{"kind": "restart"}` or `{"kind": "command", "value"}`, done only if the server is running.

## Reading the repository

- Only the newest commit of the branch is fetched, without its history. Limits: 200 MiB received, 1 GiB unpacked, 20,000 files,
  100 MiB for one file, 1 MiB for the commit, 8 MiB for all paths together and 8 MiB for the listing of one folder, 2 minutes, two at once in the panel. They count what is unpacked, not what is announced.
- Nothing from a repository is ever run: no hooks, filters, attributes, LFS, submodules or configuration. The `git` program is
  not used. A submodule and an LFS pointer are named in the preview as left out.
- A link in the repository is left out and named. A path with `..`, an empty part, a part named `.git` in any case, a
  control character, or that the node would refuse, refuses the whole pull.
- The copy in the panel's data folder is deleted after each preview and deploy, and at start.

## Preview and deploy

- A preview is `{commit, subject, author, at, added, changed, removed, edited, left_out, digest}`: paths, at most 1,000 and 128 KiB of each
  and how many more. Files are compared by their hash.
- `removed` are only files that an earlier deploy of this link wrote and the repository no longer has. Other files in the folder are never touched.
- `edited` are files that would be replaced or removed and are not as the last deploy left them, or that it did not write.
- A deploy takes the `digest` of the preview, over the commit and all paths with their hashes. If either side changed since,
  it is `conflict`, and nothing is done.
- It is a change of kind `deploy`. **The backup is always made**, whatever Integrations says; if it fails or is not complete, nothing
  is touched. The server is not stopped. Files are written whole, the removed go last. It can be rolled back.
- A deploy after a push has no person to show it to. If anything would be `edited`, it stops as `check` does and says so.
- When nothing differs there is no change, no backup and no `after`.

## Pushes

`POST /api/v1/hooks/git/{link}`, without sign-in. The body is at most 1 MiB and has 10 seconds.

- `X-Hub-Signature-256` has to be the HMAC-SHA256 of the body with the link's own secret, compared in constant time, as GitHub, Gitea and
  Forgejo send it. A missing or wrong one is the same `404` as an unknown link. GitLab signs differently and is not offered.
- The secret is made by the panel, shown once, stored encrypted, and can be made anew.
- `202` for any push that is signed. One for another branch, and an event that is not a push, does nothing. The body names no
  address, branch or commit that is used: the panel fetches what the link says.
- A delivery counts once, by its hash, for 24 hours. At most 10 a minute for a link; one that comes during a deploy leads to one
  more afterwards.
- At most 32 requests are handled at once, 8 of them from one address, counted before the body is read. Beyond that the
  answer is `429` with `Retry-After`. The address is the one a trusted proxy names.
- A link that is changed while a push is fetched is not deployed.
- A suspended server's links do nothing: a push is dropped, and nobody, an admin included, deploys.

## For the extension

`waiting` is a commit that a push found and that was not deployed. `git.preview` and `git.deploy` can take longer than a call
may wait: they then answer `{"working": true}` and are asked again with the same input. The work belongs to the person, the
link and that input; a second identical call joins it and does not count against the limit. Any other call is
`conflict` while the person has unfinished work on the same link, or on two links. One server takes one of the two fetch places. Answers are kept for at most 5
minutes, 64 in the panel. A finished deploy answers the same digest with the same change.

New grant `git`. All of these are calls with a server, by a person; none by a schedule or an event.

| `call` | Permissions | Answer |
| --- | --- | --- |
| `git.list` | `files.read` | the links |
| `git.save` `{link}` | `files.write` | the link; with a new secret also `hook: {url, secret}` once |
| `git.confirm_host` `{id, host_key}` | `files.write` | the link |
| `git.new_secret` `{id}` | `files.write` | `hook` |
| `git.remove` `{id}` | `files.write` | null; the files stay |
| `git.preview` `{id}` | `files.read` | a preview |
| `git.deploy` `{id, digest}` | `files.write`, `backups.create` | the ID of the change |

- Saving `on_push: deploy` also needs `backups.create`, and saving `after` what it does by hand needs: `power.restart` or `console.write`. The
  link goes on when that person loses access, as a schedule does.
- A preview is limited to 10 a minute for a person.
- Recorded in area `files`: `git.link`, `git.update`, `git.unlink`, `git.confirm_host`, `git.secret` and `git.deploy`, with `details.host`,
  `details.folder` and, for a deploy, `details.commit`. A deploy after a push is the panel's own (`system`).
- Deleting the server deletes its links and keys. Turning the extension off, or safe mode, also stops its pushes.
