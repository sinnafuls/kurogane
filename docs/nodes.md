# Panel and node contract

How an Akagane daemon joins a panel and stays connected. The messages are in
[`node.proto`](../crates/kurogane-proto/proto/kurogane/node/v1/node.proto).

## Certificates

The panel has its own certificate authority. It is made on first start and kept in
`KUROGANE_DATA_DIR`, outside the database, readable only by the panel. Nodes connect to
`KUROGANE_NODE_LISTEN` (default `127.0.0.1:8443`), a separate port from the web app. The panel's
certificate there is signed by that authority for the fixed name `panel.kurogane.internal`, which
nodes verify whatever address they dialled. The panel sends the authority's certificate after its
own, so that an enrolling node can check the fingerprint. TLS 1.3 only.

## Enrolment

1. The admin creates a node and gets a token once: `kgn_<secret>_<fingerprint>`. The secret is 32
   random bytes and the fingerprint is the SHA-256 of the authority's certificate, both in lower-case
   hex. It is valid for 15 minutes.
2. `akagane enroll --panel HOST:PORT --token-stdin` makes a key that never leaves the node. It
   accepts the panel only if the chain ends in an authority with that fingerprint, so nobody in
   between can take the token.
3. `Enroll` carries the whole token. The panel checks it and stores the new certificate's fingerprint in one transaction, which
   also deletes the token. Any bad, used or expired token is `UNAUTHENTICATED` with the same text.
4. The daemon stores its key, certificate and the authority's certificate with mode 0600.

`Connect` without a client certificate, or with one whose fingerprint is not a node's current one,
is `UNAUTHENTICATED`. Revoking clears the fingerprint and closes the connection. The node's identity
always comes from its certificate, never from a message.

## Connection

- The daemon sends `Hello` with every server it holds; the panel answers `Welcome`. A daemon with
  another major version, or more than one minor version behind, gets `FAILED_PRECONDITION`.
- A second connection from the same node replaces the first.
- The panel ignores, and logs, anything a node says about a server that is not its own.
- The daemon reconnects with a delay that grows from 1 to 30 seconds, with jitter. Servers keep
  running meanwhile.
- A delete is done when the daemon answers `UNKNOWN_SERVER`. Until then the panel repeats it, with a
  new command ID each time, and keeps the server's ports. A delete interrupts any other action.
- While a crashed server waits for its automatic restart, stop and kill cancel that restart. They are
  accepted, and the server stays `crashed`.
- A server that ends by itself with exit code 0 is `crashed` all the same when it wrote a crash report in
  its last two minutes (`crash-reports/*.txt` or `hs_err_pid*.log`), as Paper does. Otherwise it is `offline`.
- The panel sends one `install` for each install job, also when the node connects at that moment.
- A node's clock is not trusted: a time in the future is stored as the time the report arrived.
- The daemon reports `installing` before the outcome of an install, and does not start a server by
  itself after one. An install cut short by a restart of the daemon is reported as `install_failed`.
- Command IDs are remembered for at least an hour, across restarts of the daemon.
- After `Hello` the panel reconciles: it sends `apply` where settings changed, `delete` for servers
  marked deleted, and `start` where a server should run but is offline and never crashed. It never
  stops a server because of a reconnect unless the user asked for the stop.

## Updates

`akagane update` calls `Download` with the processor the daemon was built for, `x86_64` for example,
on a connection of its own. It needs a current node certificate, as `Transfer` does, but no `Hello`,
so a daemon too old to be welcomed can call it. The answer is a `Build` with the size and SHA-256,
then `data` in chunks of at most 256 KiB, in order. It is `NOT_FOUND` when the panel has no build for
that processor, and `RESOURCE_EXHAUSTED` when 2 downloads of the node or 8 in all are running.

The panel's builds are the files `akagane-<arch>` in `KUROGANE_DAEMON_DIR`, for `x86_64` and
`aarch64`, read and hashed once when it starts.

`Hello.build_sha256` is the SHA-256 of the program the daemon runs, read from `/proc/self/exe`. The
panel compares it with its own build to tell whether an update is there.

The command runs as root, apart from the service, which may not write its own program. It takes the
program and the settings from the `akagane` unit. The download is written to `akagane.new` beside the
program and checked; the program is kept as `akagane.old` by a second link, and the new one renamed
over it, so that the path always has a program. When the daemon is welcomed it writes its build and
process ID to `welcomed` in the data directory, having removed that file when it started. The command
waits for that line to name the new build and the service's process, and otherwise renames
`akagane.old` back. A lock, `/run/akagane-update.lock`, keeps two updates apart.

## Files

The panel checks who may do what; the node carries it out. The node still trusts no path: each one is
opened relative to the server's directory through one file layer, which SFTP, config files and later
backups use as well.

- `FileRequest` is answered by a `FileResponse` with the same ID, within 10 seconds but for hashing and measuring. Requests on one
  server's files may run side by side, and never hold up a command.
- **Archives.** `compress` and `extract` are answered `OK` once they have begun, and `FileJobStatus`
  then reports progress and the end. A repeated ID does not begin again. `Hello` lists the jobs that are
  running or waiting and, of those that ended within the last hour, the latest 8 of each server, so that
  the panel learns of an end it missed. A job that the panel holds open and `Hello` does not list was cut
  short, and has failed. A node works on 4 archives at once; the others wait their turn.
- **Transfers.** To move a file's content the panel sends `OpenTransfer`. The daemon then calls
  `Transfer` on a connection apart from `Connect`, so that a large file cannot delay a command. The
  panel accepts an ID once, within 10 seconds, and only from the node it asked.
  - Download: `start`, `file`, `data` as often as needed, `end`, all from the daemon. A file that cannot
    be opened is `start`, `end`.
  - Upload: `start` from the daemon, then `data` and `end` from the panel, then `end` from the daemon
    once the file is in place. The daemon may send its `end` early to refuse, and the panel then stops.
  - A stream that ends without `end` was cut short: the panel breaks off the download, and the daemon
    throws the upload away. So does 60 seconds of silence.
  - An upload is written outside the server's directory, on the same file system, counts towards the
    disk limit, and is moved into place at the end. The daemon removes leftovers when it starts.
- A version is made from the file's identity, size and times, so it changes when the file is written.
- **Many files at once.** `ReadFiles` gives the beginning or end of up to 256 files, 1 MiB of each and 3 MiB in
  all. `HashFiles` gives SHA-1, SHA-256, SHA-512 and CurseForge's fingerprint of the files directly in a directory,
  2,000 of them and none over 1 GiB, and leaves out those the panel says it knows by size and time. `MeasurePaths`
  adds up what is below up to 64 paths. None of the three follows a link out of the server's directory, and a
  missing file is left out. `truncated` says that something did not fit. Hashing and measuring can take minutes, so
  a node works on 2 of them at once, apart from the other requests.

## Trash

`RemoveFiles.trash` moves what is removed to `servers/.trash/<server>` in the data directory: outside the server's
directory, on the same file system, so it is one rename. What says where it was and when is on the disk before the
move, so a daemon that stops at any point loses nothing and leaves nothing unlisted. A move that fails leaves the
original. The trash counts towards the disk limit, and backups do not have it. `RestoreTrash` makes missing parents
and never replaces anything (`EXISTS`). The daemon removes what is 7 days old, also for a server that is off. A
reinstall and a restore leave the trash; deleting the server removes it.

## Sleep

With `ServerSpec.sleep` the daemon asks the running game every 30 seconds how many play, with a Server List Ping to
the container's own address, since the published port also accepts while the game does not answer. After
`after_seconds` of nobody, the server is stopped as usual and `ServerStatus.asleep` set, which lasts over a restart of
the daemon. No answer, or one that cannot be read, counts as in use.

While it sleeps the daemon listens on the game's address and port, and frees them before a start. It answers the
server list without waking. Joining wakes the server if the name is one a player can have, `banned-players.json`
and `banned-ips.json` do not name the player or address, and, with `white-list=true`, `whitelist.json` names the
player; a list that cannot be read then lets nobody in. While something else holds the server, a join is told to try
later. It takes packets of at most 2 KiB, 5 seconds for each connection, 64 connections at once for a server and 10
a minute from one address (IPv6 by /64). A start, stop, kill, delete or a spec without `sleep` ends the sleep.

## Backups

`BackupRequest` is answered by a `FileResponse`, and `FileJobStatus` and `Hello` report on `create` and `restore`,
as with archives. The two take turns with archives, 4 at once on a node. Imports
have 4 turns of their own, as a slow source can hold one for long.

- **On the node's own disk** a backup is `backups/<server>/<backup>.tar.gz` in the daemon's data directory,
  outside every server's directory. It is written under another name and renamed when it is complete.
  The server's directory goes with its last backup.
- **In storage** the panel begins a multipart upload and the daemon sends parts of 64 MiB, the last one smaller,
  holding one at a time. It asks for the address of each with `BackupUrlRequest`, and again when a part has to be
  repeated. `BackupMade` has the `ETag` of each part, with which the panel completes the upload. The daemon never
  gets a key. The panel answers only for an open job of a server of that node.
- The daemon refuses an address that is not `https` or leads to a private or other special address, unless
  `private_allowed` is set. It checks the address it connects to, follows no redirect, and never logs the URL.
- A create or restore that `Hello` does not list was cut short. The panel then marks it failed, ends the upload,
  and sends `remove` for one on the node's disk.
- **Restore.** The archive is unpacked in the staging area and its size and SHA-256 compared. A marker is then
  written and the two directories change places by renaming. A daemon that finds the marker when it starts
  finishes the exchange. A download from storage gets 15 minutes for each 64 MiB begun, and then the restore
  fails. Files get the container user as owner, and no setuid or setgid bits.
- `DownloadBackup` sends a backup from the node's disk over `Transfer`, like any file.

## Moving

[`api/moves.md`](api/moves.md) has the order. For the daemon it is made of parts it has: the old node makes a backup on
its own disk with the move's job as its ID and sends it with `DownloadBackup`; the new one takes it with `UploadBackup`,
gets `apply`, and then `restore`, which a server that was never installed (`created`) accepts too. It is `offline`
afterwards.

- `UploadBackup` is `start` from the daemon, `data` and `end` from the panel, then `end` from the daemon once the
  archive has its name. It is written under another name, counted and hashed, and thrown away when either is wrong,
  after 60 seconds of silence, or when less than 5% of the disk is free. One that is there already with that size
  and hash is `OK` at once.
- The backup of a move is asked for with `CreateBackup.moving`. The server has to be off, with nothing else being done
  to it (`BUSY`), and a planned automatic restart is cancelled. Nothing that began before the request changes its files
  any more, neither while it is packed nor afterwards: changes under way end first, uploads and open write handles fail
  for good, and its SFTP sessions are ended. Nothing stays locked: what is asked for after the job works as usual.
- Until the switch the panel takes from the new node only what is about the open move, and never starts the server
  there.

## Mounts

`AKAGANE_MOUNTS` is a list of absolute directories, separated by commas; empty by default, and sent in `Hello`. The
daemon does not start with one that is missing, a link or reached through one, `/`, or that holds or is inside its own
data directory, Docker's, `/proc`, `/sys`, `/dev`, `/etc`, `/run` or `/var/run`, or with one that is inside another of
the list. A mount whose `source` is not exactly one of them fails the start with a message.

Mounts are private, and a file system mounted below an allowed directory is not visible in the container. Docker cannot
set `nosuid` or `nodev` on a bind mount, so it keeps the flags of the file system it comes from; `no-new-privileges`
makes setuid bits do nothing, and without capabilities no device can be made. The container's user, capabilities and
other limits are the same as without.

## SFTP

The daemon listens for SFTP itself, on `AKAGANE_SFTP_LISTEN` (default `0.0.0.0:2022`, empty for none),
and tells the panel the port and host key fingerprint in `Hello`. The host key is made on first start
and kept beside the node's other keys.

- Every sign-in is a `SftpLogin` to the panel, which answers `SftpAccess` only for servers of the node
  that asks. The daemon stores and logs no password. The methods are `password` and `publickey`; for a key the panel is asked twice, before and
  after the client has proved that it holds it.
- For each open session the daemon sends `SftpRenew` every 3 seconds and uses the permissions of the
  latest answer, on files that are already open too. It ends the session when `allowed` is false or
  after 30 seconds without an answer.
- Only the `sftp` subsystem exists: no shell, commands, forwarding or agent.
- Before sign-in a connection has 30 seconds and 6 attempts. The daemon accepts 128 signed-in
  connections, 32 of them for one server, and apart from those 64 that have not signed in, 10 of them
  from one address. An IPv6 address counts as its /64 network.

## Containers

Every server runs with a non-root user, all
capabilities dropped, `no-new-privileges`, the default seccomp profile, a read-only root, only the
server's directory and a small `/tmp` writable, memory, CPU and process limits, and a bridge network
made for game servers, with traffic between containers off and 169.254.0.0/16 blocked. Install containers
get exactly the same restrictions, plus a time limit, so an install image must already hold the
tools its script uses.

An admin can turn on `install.root` for a template whose script installs system packages. Its install
container then runs as root with a writable root file system and the capabilities `CHOWN`,
`DAC_OVERRIDE`, `FOWNER`, `SETGID` and `SETUID`. Every other restriction stays. What it writes outside the
server's directory counts towards the disk limit. Afterwards the daemon gives the server's files to the
container user and removes setuid and setgid bits. Servers never run as root. An install that leaves
more than 1,000,000 files and folders is not handed over: it has failed, and the server cannot be
started or installed again until enough of them are deleted. Deleting the server still works.

**Startup.** The daemon passes `startup` unchanged as `STARTUP` and each variable as an environment
variable. It never fills values in, because a value such as `$(id)` would then run as a command. The
image's entrypoint turns `{{NAME}}` into `${NAME}`.

`SERVER_IP` is always `0.0.0.0`. A container is on a bridge network and cannot listen on the node's own
address; `ports` says which of the node's addresses lead to it.

**Config files.** Before each start the daemon sets the keys in `config_files`, through the same file
layer as everything else, and leaves the rest of each file as it is. A missing file is made, except
with the parser `file`, which only replaces lines that are there. A file that cannot be parsed is left
alone, and the start fails with a message that names it.

In YAML and JSON a key in `booleans` is always written as a boolean. Any other key that holds text now
stays text. Otherwise a whole number is written as a number, a fraction only if the key holds a number
now, and `true` or `false` as a boolean only if it holds a boolean now. Everything else is written as
text.

The daemon refuses settings with more than 64 config files, 1024 keys in all of them together, 2048 bytes
in a key or 64 KiB in a value.

Containers carry the label `kurogane.server=<id>`, by which a restarted daemon finds them.

**Private networks.** A server that the panel put in a private network is on two networks: the game network, which is
as above, and a bridge of its own network, `<namespace>-pn-<id>`, where traffic between containers is on. Its published
ports, its way out and the address the daemon asks the game at stay those of the game network. The second one is
`internal`, so it leads nowhere. It has no IPv6 and takes 32 addresses from `AKAGANE_PRIVATE_NETWORK_POOL`, passing over
every range that a route of the machine or a Docker network already uses. Install containers join none.

Its bridge gets the two rules that block 169.254.0.0/16 and a third, in `INPUT`, that drops everything from it to the
host itself, with the comment `akagane:<network>:host`. They are there before a container joins.

Joining and leaving take effect on a running server. The daemon looks at a member's container every 5 seconds and
puts back a membership that was taken away, and leaving is tried until it is done. Every start joins or leaves first, and
a server that cannot do so is not started: its `problem` says why. Also every 5 seconds the daemon removes each private
network that no server's settings name any more, with its rules. It uses and removes only networks that carry its own
label, and removes none while it cannot read one of its servers.
