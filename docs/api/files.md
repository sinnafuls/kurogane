# Files and SFTP contract

A server's files over the web API, and how SFTP access is given out. Sign-in, origin checks,
response headers and the error format are in [`auth.md`](auth.md); who may see a server, jobs and the
naming of fields are in [`servers.md`](servers.md). How the panel and the node carry this out is in
[`nodes.md`](../nodes.md).

## Endpoints

All are under `/api/v1/servers/{id}`. Besides the errors named here, each can answer `401`, `403`
(another origin, or a permission that is missing), `404` and `503 node_offline`.

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /files?path=/` | `files.read` | `200` `Directory` | `409 conflict` if it is not a directory, `422` |
| `GET /files/content?path=` | `files.read` | `200`, the bytes | `409 conflict` if it is not a file, `422`, `429` |
| `PUT /files/content?path=` | `files.write` | `204`, with `ETag` | `408`, `409 conflict`, `409 file_exists`, `409 file_changed`, `422`, `429`, `507 disk_full` |
| `POST /files/directories` | `files.write` | `204`; body `{path}` | `409 conflict`, `409 file_exists`, `422`, `507` |
| `POST /files/rename` | `files.write` | `204`; body `{from, to}` | `409 conflict`, `409 file_exists`, `422` |
| `POST /files/delete` | `files.write` | `204`; body `{paths, permanent?}`, into the trash unless permanent ([`more-tools.md`](more-tools.md)) | `409 conflict`, `422` |
| `POST /files/compress` | `files.write` | `202` `{job}`; body `{paths, destination}` | `409 conflict`, `409 file_exists`, `422`, `507` |
| `POST /files/extract` | `files.write` | `202` `{job}`; body `{path, destination}` | `409 conflict`, `422`, `507` |
| `GET /sftp` | `files.sftp` | `200` `SftpDetails` | |
| `POST /sftp/password` | `files.sftp` | `201` `SftpPassword`, replacing the one before | `429` past 10 in 15 minutes per person |
| `PUT /sftp/password` | `files.sftp` | `204`, replacing the one before; body `{password}` | `422`, `429` counted together with `POST` |
| `DELETE /sftp/password` | `files.sftp` | `204`, also when there is none | |

**Paths.** A path starts with `/`, which is the server's directory. `.` and `..` as a part, a null
character, more than 4096 bytes, or a part over 255 bytes is a `422` naming `path`, `from`, `to`,
`destination` or `paths`. So is the directory itself where something is to be written, renamed or
deleted. A link is followed only while it stays inside the server's directory: one that leads outside
is `404`, the same as something missing. Renaming and deleting act on a link itself.

**Listing.** At most 10,000 entries, in no particular order; `truncated` says that there are more.
Names are untrusted text. A name that is not valid Unicode is shown with replacement characters as
kind `other`, and cannot be opened, renamed or deleted by itself.

**Busy.** While a server is being installed, reinstalled or deleted, its files can be read but not
changed: `409 conflict`. A running server's files can be changed.

**When the node cannot do it.** These hold for every request that needs the node:

- It is not connected, does not answer within 10 seconds, or does not open a transfer within 10
  seconds: `503 node_offline`. A change that was already sent may still happen.
- It tried and failed, as when its disk has an error: `503 unavailable`.
- It already has 32 file requests from the panel to answer: `429 rate_limited`.
- It does not know the server, as before the first install: `409 conflict`.
- An upload on which the node is silent for 60 seconds: `503 node_offline`. A download has already
  begun by then, so it breaks off.

## Content

Bodies are raw bytes, never JSON or multipart, and neither the panel nor the node holds a whole file in
memory.

- **Download:** `application/octet-stream` as an attachment under the file's name, with
  `Content-Length`, a strong `ETag`, and `sandbox` added to the usual `Content-Security-Policy`, so
  that no browser runs it as part of the panel. If the file cannot be read to the end the connection breaks off, and never
  looks complete. Ranges are not supported. In the attachment's name, control characters and those
  that change the direction of text (U+061C, U+200E, U+200F, U+202A to U+202E, U+2066 to U+2069) are
  each replaced by `_`, so that a name cannot disguise its ending.
- **Upload:** there is no size limit but the server's disk limit. Missing directories on the way are
  made. The file appears whole or not at all: an upload that is cut short leaves what was there
  before. If the browser sends nothing for 30 seconds it is `408`.
- `If-Match: "<etag>"` replaces the file only if it is still that version, else `409 file_changed`,
  also when it is gone. `If-None-Match: *` never replaces one, else `409 file_exists`. Without either
  the file is replaced. Any other value of these headers is `400 bad_request`.
- One person may have 8 transfers open at once, and one node 32. More is `429 rate_limited`.

## Changes

- **Making a directory** needs its parent to exist (`404`).
- **Rename** also moves. It never replaces anything, and the new parent directory must exist (`404`).
  A directory cannot be moved into itself, also not by way of a link: `422` on `to`.
- **Delete** takes 1 to 1000 paths and removes directories with all they hold. A path that is already
  gone is no error. If one cannot be removed, the ones before it stay removed. It is `409 conflict`
  when a running server keeps adding to a directory faster than it can be emptied.
- **Compress** takes 1 to 1000 paths in one directory, else `422` on `paths`. `destination` ends in
  `.zip` or `.tar.gz`, else `422`, and must not exist. It cannot be one of `paths` or inside one, also
  not by way of a link: `422` on `destination`. A path given twice is packed once. Links and special
  files are left out. The job fails when the files' sizes add up to more than the server's disk limit,
  as sparse files can, or when their paths add up to more than 128 MiB.
- **Extract** reads `.zip`, `.tar`, `.tar.gz` and `.tgz`, else `422` on `path`. It replaces files of the
  same name. Links and special files in the archive are left out. The job fails at an entry that leads
  outside the destination, at more than 100,000 entries, when the disk limit is reached, and when all
  that it unpacks or skips adds up to more than the disk limit, also where one entry replaces another.
  What was unpacked before that stays.

Compress and extract are jobs of kind `compress` and `extract`, read at `GET /jobs/{id}`, with
`progress` in percent. A server has one of them at a time, else `409 conflict`. They are not sent over
the console socket. A restart of the node, or a delete of the server, ends one as `failed`.

## SFTP

SFTP connects straight to the node, at the server's public address and the node's SFTP port.

- **Username:** the account's username, a dot, and the last 12 hex digits of the server's ID.
- **Password:** made by the panel, 32 letters and digits, and shown once, or chosen by the person: 12 to
  128 printable ASCII characters, spaces included and not trimmed. It belongs to one person and one
  server, because the node that server is on gets to see it. Only an Argon2id hash is stored. The
  account's own password never works, and choosing it is a `422` on `password`.
- **What it allows** follows from the person's permissions at that moment: `files.sftp` to sign in,
  `files.read` to list and read, `files.write` to change anything. A suspended server lets in admins
  only. An admin who must use two-factor and does not has only what they would have as a user.
- A new password, a deleted one, lost access or suspension ends open sessions within 5 seconds. A
  session also ends when the panel cannot be asked for 30 seconds, and nobody can sign in while the
  node is not connected to it.
- **Rate limits** are those of signing in, counted apart: 10 failures per username and 30 per client
  address and node in 15 minutes. At the limit even the right password is refused.
- **Connections:** 32 signed in per server and 128 per node. Those not signed in yet are counted
  apart: 64 per node and 10 per client address, where an IPv6 address counts as its /64 network.
- Links cannot be made over SFTP. Owner and group cannot be changed, and of the mode only the
  read, write and execute bits.
- The same path rules, disk limit and busy rule as above hold. A file being written over SFTP is
  changed in place.
