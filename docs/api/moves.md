# Moving a server between nodes

Admins only: `403` for others who can see the server. Sign-in and errors are in [`auth.md`](auth.md), jobs in
[`servers.md`](servers.md), what the nodes do in [`../nodes.md`](../nodes.md).

| Request | Success | Errors |
| --- | --- | --- |
| `POST /servers/{id}/move` | `202` `{job}`; body `{node_id, port?}` | `409 conflict`, `409 port_taken`, `422`, `503 node_offline` |
| `POST /servers/{id}/move/cancel` | `202` | `409 conflict` when none is under way or it is past the switch |

- The server has to be off (`offline`, `crashed` or `install_failed`) with no other job open, else `409 conflict`.
  Until the move ends nothing else may be done to it, as during a restore. Both nodes have to be online.
- `node_id` is another node, else `422`. Each port keeps its number if that is free on the new node, and
  otherwise gets the lowest free one; `port` names the primary one. Too few free ports is a `422` on `node_id`.
  The ports are held for the move from its start.
- The job has kind `move`, and `progress` in percent for all steps together.

**Order.** Nothing on the old node is changed or removed before the switch.

1. The old node packs the server's files as it does for a backup on its own disk.
2. The panel relays that archive, and each complete backup on the old node's disk, to the new node, which checks
   size and SHA-256. Nothing is kept on the panel's disk.
3. The new node gets the settings and unpacks the archive as in a restore, which checks the hash again.
4. **The switch**, in one transaction: node, ports and backups change, and what is on the old node is marked for
   removal.
5. The old node is told to delete its copy, again and again until it says that nothing is left. An old node that
   is away does not hold up the server.

**Failure.** Anything that goes wrong before the switch, a restart of the panel and a cancel included, ends the job
as `failed`. The server stays on its old node with its old ports, and can be started at once. What reached the new
node is removed in the same way as in step 5. What is to be removed is stored in `node_leftovers` before the node is
asked for anything, so that nothing is forgotten. A node with such rows cannot be deleted: `409 node_in_use`.

A crashed or stopped server stays off after a move. Databases, schedules, members and backups in storage stay as
they are. An SFTP password goes on working, at the new node's address.

Recorded in area `settings` as `server.move`, with `details.from` and `details.to`, the nodes' names, when it
begins, and as `server.move_failed` by the system with the same details.
