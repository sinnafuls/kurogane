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
