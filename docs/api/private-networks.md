# Private networks

Lets servers of one owner on one node reach each other, such as Velocity and its backends. Without one, no server can reach
another except through its public ports. Sign-in and errors are in [`auth.md`](auth.md), nodes in [`../nodes.md`](../nodes.md).

## Requests

| Request | Success | Errors |
| --- | --- | --- |
| `GET /private-networks` | `200` list: the caller's own, and all for an admin | |
| `POST /private-networks` | `201` `PrivateNetwork`; body `{name, node_id, owner_id?}` | `409 name_taken`, `409 conflict` past 10 for an owner, `422` |
| `PATCH /private-networks/{id}` | `200`; body `{name}` | `409 name_taken`, `422` |
| `DELETE /private-networks/{id}` | `204`; its servers leave it first | |
| `PUT /private-networks/{id}/servers/{server}` | `200` `PrivateNetwork`; body `{alias}` | `409 name_taken`, `409 conflict`, `422` |
| `DELETE /private-networks/{id}/servers/{server}` | `204` | |

A `PrivateNetwork` is `{id, name, owner: {id, username}, node: {id, name, needs_update}, servers: [{id, name, alias, port, applied}]}`.

- **Who.** The owner of the network and admins; `404` for anyone else, members of its servers included, since a network opens
  every server in it to the others. `owner_id` is for admins, else `403`. An owner can only name a node on which they have a server.
- Adding or removing a server also needs `network.write` on it, `403` otherwise. An API key needs `network.write`, and one that is
  limited to some servers sees only networks whose servers are all among them, and makes none.
- **Only servers that the network's owner owns, on its node**, else `422` on `server`. That is checked in the transaction
  that stores it, with the server's row locked. A server is in one network at most, and a network has at most 20.
- `alias` is how the others reach it: `a-z`, `0-9` and `-`, 1 to 32 characters, beginning and ending with a letter or digit, once in a
  network, and not `localhost`. The page shows `alias:port` with the server's primary port, to be copied.
- **A server that gets another owner leaves its network in the same transaction.** One in a network cannot be moved to another
  node: `409 conflict` that says so. A copy is in none. Deleting a server, or an owner's account, takes it out.
- `applied` is null while the node has not said, false with the node away or when it could not be done.
- A node whose daemon does not know private networks is `409 conflict`, which says to update it. It is never taken for done.
  `node.needs_update` is true while its daemon, as last connected, is such a one, so that the page says it of the members too.

## On the node

- A network is a Docker bridge of its own, named after its ID, with traffic between its containers on. It is `internal`: it has no way out,
  and gives no route to the host's other networks. The server **stays on the game network as well**, which is as before, with
  traffic between containers off; its published ports, its way out and its address for the panel's questions are those of that network only.
- The rules that block 169.254.0.0/16 are there for its bridge before any container joins, and are put back like the others.
- It is a private IPv4 range of 32 addresses, from a pool that the node's operator can change. A range that is in use
  on the machine is passed over. Docker's own pools are left alone, since they run out after some 30 networks.
- Joining and leaving take effect at once for a running server. **Leaving is what must not fail**: it is tried until it is done, and a
  server is not started on a network it has left. A server that cannot join does not start without saying so: the reason is its `problem`.
- What a server should be in is part of its settings, kept by the daemon, and put right after a restart of the daemon or of Docker, and
  by the sweep. A network that no server is in any more is removed, and only one that this daemon made.
- Installs are in no private network. So are containers that the daemon did not make: it refuses to use a network it did not make itself.
- Every port of a server is open to the others in its network, also those that are not published, such as RCON. The page says so.

## Recorded

In area `settings`, for each server: `private_network.join` and `private_network.leave`, with `details.network` and, for the first,
`details.alias`. In category `admin`, by whoever did it: `private_network.create`, `.update` and `.delete`, with `details.network`.
