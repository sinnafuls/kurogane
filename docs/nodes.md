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
- The panel sends one `install` for each install job, also when the node connects at that moment.
- A node's clock is not trusted: a time in the future is stored as the time the report arrived.
- The daemon reports `installing` before the outcome of an install, and does not start a server by
  itself after one. An install cut short by a restart of the daemon is reported as `install_failed`.
- Command IDs are remembered for at least an hour, across restarts of the daemon.
- After `Hello` the panel reconciles: it sends `apply` where settings changed, `delete` for servers
  marked deleted, and `start` where a server should run but is offline and never crashed. It never
  stops a server because of a reconnect unless the user asked for the stop.

## Containers

Every server runs with a non-root user, all
capabilities dropped, `no-new-privileges`, the default seccomp profile, a read-only root, only the
server's directory and a small `/tmp` writable, memory, CPU and process limits, and a bridge network
made for game servers, with traffic between containers off and 169.254.0.0/16 blocked. Install containers
get exactly the same restrictions, plus a time limit, so an install image must already hold the
tools its script uses.
Containers carry the label `kurogane.server=<id>`, by which a restarted daemon finds them.
