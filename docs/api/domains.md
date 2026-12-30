# Friendly addresses

DNS records for servers, made through Cloudflare. Sign-in, origin checks and the error format are in
[`auth.md`](auth.md); pages and the naming of fields are in [`servers.md`](servers.md).

There are two kinds of domain. A **shared** one is set up by an admin for everyone, and its records always lead to the
server's own node. A person's **own** one uses that person's token, and the person chooses where records lead.

## Tokens

| Request | Who | Success | Errors |
| --- | --- | --- | --- |
| `GET`, `POST /admin/dns-credentials` | admins | `200` list, `201` `DnsCredential`; body `{name, token}` | `409 name_taken`, `422`, `429`, `503 unavailable` |
| `PATCH`, `DELETE /admin/dns-credentials/{id}` | admins | `200`, `204`; body `{name?, token?}` | `409 conflict`, `409 name_taken`, `422`, `429`, `503 unavailable` |
| `POST /admin/dns-credentials/{id}/test` | admins | `200` `DnsCredential` with the new result | `429` |
| `GET /admin/dns-credentials/{id}/zones` | admins | `200` list of `{zone_id, domain}`, asked of Cloudflare | `429`, `503 unavailable` |
| the same under `/account/dns-credentials` | the person | the same | the same, and `409 conflict` past 10 |

- `DnsCredential` has `id`, `name`, `last_four`, `tested_at` and `problem` (null when the last test worked). The token
  is stored encrypted, bound to the credential's ID, and never sent back.
- API keys get `403` on those under `/account`, as on the rest of it. The personal ones of others are `404`, also for
  admins.
- **Only limited API tokens.** One that begins with `cfk_`, or is 37 to 45 lower-case hex digits, is Cloudflare's
  global key: `422` on `token`. The token is sent only as `Authorization: Bearer`, which such a key does not work with.
- Storing and testing check that the token is active and sees at least one domain. They also try to read the domain's
  settings and the user's tokens: a token that may do either can do more than edit DNS, and is a `422` on `token`
  that says so. Cloudflare does not let a token list its own permissions, so this finds the common mistakes, not all.
- Storing, replacing and testing count together towards the `429`, 10 in 15 minutes for each person. Requests to
  Cloudflare stay under its 1,200 in 5 minutes for each token, and wait as long as `retry-after` says.
- A credential whose domains are shared, or that has records, cannot be deleted: `409 conflict`.
- A token goes only to `https://api.cloudflare.com`. Redirects are not followed. It is never in a log, an answer, an
  audit entry or a message to a node.

## Shared domains

| Request | Success | Errors |
| --- | --- | --- |
| `GET /admin/domains` | `200` list of `SharedDomain` | |
| `POST /admin/domains` | `201` `SharedDomain`; body `{credential_id, zone_id, per_server, reserved}` | `409 name_taken`, `422`, `503 unavailable` |
| `PATCH /admin/domains/{id}` | `200` `SharedDomain`; body `{enabled?, per_server?, reserved?}` | `422` |
| `DELETE /admin/domains/{id}` | `204` | `409 conflict` while servers use it |

- Admins only, `404` for others. `credential_id` is one of the panel's own.
- `SharedDomain` has `id`, `domain`, `credential_id`, `enabled`, `per_server` (0 to 100, 1 by default), `reserved` and
  `used`, the number of names on it.
- `www`, `mail` and `panel` are always reserved; `reserved` holds up to 200 more. A reserved name covers what is below
  it too: `mail` also reserves `a.mail`. Admins are held to it like everyone else.
- One that is not enabled takes no new names. Those there stay and are kept up to date.

## A server's addresses

Under `/api/v1/servers/{id}`.

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /domains` | `network.read` | `200` `ServerDomains` | |
| `POST /domains` | `network.write` | `201` `ServerDomain` | `409 name_taken`, `409 domain_limit`, `409 conflict`, `422`, `503 unavailable` |
| `DELETE /domains/{domain}` | `network.write` | `204` | |

`ServerDomains` has `items`, `shared` (each `{id, domain, used, limit}` that takes new names, with what this server
uses of it) and `own` (the caller's own credentials as `{id, name}`, never those of others).

**A `ServerDomain`** has `id`, `hostname`, `kind`, `target`, `shared`, `address` (what a player types: with the port
unless `kind` is `minecraft`), `status` (`active`, `updating` or `failed`), `problem` and `created_by`.

**Making one.** The body is `{domain_id, name, kind}` on a shared domain and
`{credential_id, zone_id, name, kind, target}` on an own one.

- `name` is one or more labels of letters, digits and hyphens, each 1 to 63 long and not beginning or ending with a
  hyphen, stored in lower case; the whole host name at most 253. On an own domain it may also be empty, for the domain
  itself.
- `kind` is `minecraft` or `address`. `minecraft` needs the capability `minecraft-java`, else `422`.
- **A shared domain has no `target`:** any is a `422` on `target`. Its records lead to the public address of the
  server's node and nowhere else, whatever the caller's rights.
- On an own domain `target` is null for the server's node, or an IPv4 address, an IPv6 address or a host name.
- `credential_id` must be the caller's own, else `422`, the same as one that does not exist. This holds for admins too.
- **Limit.** A server may have `per_server` names on each shared domain: `409 domain_limit` past it. It is counted
  under a lock, so that two requests at once cannot pass it. A server may have 50 names in all.

**Records.** An address is an `A` or `AAAA` record, and a host name a `CNAME`. `minecraft` adds an `SRV` record
`_minecraft._tcp.<hostname>` with priority 0, weight 5 and the port of the server's primary TCP address. Its target is
the host name itself when that has an `A` or `AAAA` record, and otherwise the node's or target's host name, because an
`SRV` record must not lead to a `CNAME`. All are DNS-only (`proxied: false`) with a TTL of 60 seconds.

## Never touching what is not ours

- Before making a record, the panel looks up the host name. If any record is there that would clash, `A`, `AAAA` or
  `CNAME`, or an `SRV` of the same name, it is `409 name_taken`. Nothing is overwritten.
- Each record is stored before Cloudflare is asked to make it, and carries the comment `kurogane:<id of our row>`. If
  the answer is lost, the panel finds the record by that comment and goes on from there.
- Before changing or deleting a record, the panel reads it, and does so only if the ID, name, type and comment are the
  ones stored. If not, someone has changed it: it is left as it is, and the panel forgets it, with a warning in the
  log and in `problem`.
- If one of several records of a name cannot be made, those made for it are removed.

**Keeping up.** Records are updated when the server's primary port, its node or its node's address changes, for records
with no `target` of their own. Deleting a server, or one of its addresses, removes the records. The rows outlive the
server until Cloudflare has confirmed the removal, tried again with growing pauses, so nothing is left behind when
Cloudflare is away or a token was revoked. A name being removed is no longer listed, but still taken.

Removing a member, or the server getting another owner, leaves addresses as they are. The person whose token made one
can always delete it, and so can whoever has `network.write`: that uses the token to remove its own record and nothing
else.

## What people are told

The page says that a record shows the node's IP address to everyone, and that players of games other than Minecraft Java
still have to enter a port that is not the game's usual one.

## Recorded

In area `settings`, target the server: `domain.create` and `domain.delete`, with `details.hostname`. In category `admin`:
`dns_credential.create`, `dns_credential.update`, `dns_credential.delete`, for a person's own too, with the credential as
the target, and `shared_domain.create`, `shared_domain.update`, `shared_domain.delete`.
