# Nodes: settings and addresses

## Changing a node

`PATCH /admin/nodes/{id}`, admins only and never with an API key, answers `200` with the `Node`. Every field may be
left out, which leaves it as it is.

| Field | Meaning |
|---|---|
| `name` | As when adding a node. `409 name_taken` |
| `public_address` | Host name or IP address, as when adding a node. SFTP and the records of friendly addresses use it |
| `public_ip` | An IPv4 or IPv6 address shown for the node's servers, or null to show `public_address` |
| `memory_limit_bytes`, `disk_limit_bytes` | How much its servers may be given in all, or null for no limit. Above 0, else `422` |

- `Node` has these fields too, and `disk_allocated_bytes` beside `memory_allocated_bytes`.
- A limit below what is given out already is accepted. No server is stopped or changed by it.
- The daemon needs no restart: nothing of this is kept on the node.
- When `public_address` changes, the friendly addresses that lead to the node are brought up to date, as after a move.
- Recorded as `node.update` on the node, with the changed fields and their new values in `details`. A request that
  changes nothing records nothing.

## The address of a server

- `Server.address` is `public_ip`, or `public_address` without one, and the primary port. IPv6 is in brackets.
- `Server.domain` is what a player types for its oldest friendly address that is `active`, or null.
- The server's own pages show and copy `domain` when there is one, and otherwise `address`. Lists, the search and the
  Network page show `address`.

## Limits of a node

Its servers may be given at most `memory_limit_bytes` and `disk_limit_bytes` in all. Past either, the answer is
`409 node_full`, which says whether it is memory or disk and how much is left. Nothing is stored then.

- It holds for everything that gives a node more: a new server, a clone, a move to it, a server copied from
  Pterodactyl, and a higher limit for a server that is there. Admins are held to it too.
- For a server that is there, only what is raised is checked. Lowering a limit, or changing something else, always
  works, also on a node that is over its limit.
- What counts is what servers are given, not what they use, whatever their state, until they are deleted. A server
  that is being moved counts on both nodes until the move ends.
- It is counted under a lock on the node, so that two requests at once cannot pass it together.
- A server copied from Pterodactyl that does not fit fails by itself, with the reason; the others go on.

## Updating a node

The panel's image holds the daemon that belongs to it. On the node, `sudo akagane update` fetches it over the node
port, with the node's own certificate and the authority it pinned when it enrolled. The command holds no secret and
is the same for every node. The panel cannot start an update by itself.

1. It asks the panel for the build for its processor, with the `Download` call of `node.proto`. The first message has
   the size and SHA-256, and what arrives has to match both. Nothing else is accepted in its place.
2. If that is the build it has, it says so and changes nothing.
3. It writes the new file beside the old one, runs it with `--version`, keeps the old one as `akagane.old`, renames
   the new one into place and restarts the `akagane` service.
4. If the new daemon has not been welcomed by the panel within 60 seconds, it puts the old one back, restarts the
   service again and exits with an error that says why. Otherwise it removes the old one.

- Game servers keep running, as at any restart of the daemon.
- It needs root and the systemd service, and says so without them. Two updates at once are refused.
- A daemon too old for the panel to welcome can still update.
- The daemon in the image is linked statically, so that it runs whatever C library the node has. It is built for the
  processor of the image. For a node with another one the panel has no build, and says so.
- The service file is not changed by an update.

`Node.update` is `current`, `available`, `unavailable` (the panel has no build for its processor), or `unknown` (not
connected, or a daemon that does not say which build it is). It goes by the SHA-256 of the program, not the version.
