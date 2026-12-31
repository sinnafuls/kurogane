# Accounts contract

Two-factor sign-in, API keys, sessions, users and invites. Signing in with a password, origin checks and the
error format are in [`auth.md`](auth.md); pages and the naming of fields are in [`servers.md`](servers.md).
What is recorded of all this is in [`members.md`](members.md).

## Two-factor sign-in

`POST /api/v1/auth/login` takes an optional `code`: six digits from an authenticator app, or a recovery code.
Spaces and hyphens in it are ignored, and so is letter case.

| Case | Answer |
| --- | --- |
| Wrong name or password, with or without a code | `401 invalid_credentials` |
| Right password, two-factor is on, no code | `401 two_factor_required` |
| Right password, wrong or used code | `401 invalid_code` |
| Right password and code, or two-factor is off | `200` and a session |

The panel keeps nothing between the two requests: the second one sends the name and password again.

- Codes are TOTP as in RFC 6238: SHA-1, 6 digits, 30 seconds. One step before and after the current one is
  accepted. A step that was used, or an earlier one, is never accepted again for that account.
- An account has 10 wrong codes in 15 minutes, wherever they come from, then `429`. They also count by address.
  Only someone with the right password gets that far. `two_factor_required` neither counts nor clears a count.
- There are 10 recovery codes of 80 random bits, each good for one sign-in. Only their SHA-256 is stored.
- TOTP secrets are stored encrypted with XChaCha20-Poly1305, bound to the account's ID. The key is
  `secret.key` in `KUROGANE_DATA_DIR`, made on the first start and readable only by the panel. The panel does
  not start when the file is damaged, or when it is missing while the database has encrypted secrets.

**Who must use it.** An admin sets it to `nobody`, `admins` (the default) or `everyone`. Someone who must and
does not is asked at their next sign-in: the session's `two_factor_setup_required` is true, and until they
have set it up everything is `403 two_factor_setup_required`, except the session itself, signing out and the
endpoints under `/account/two-factor`. Sessions that were open before the rule changed go on. Someone who is
made an admin and must now use it is asked at once, in the sessions they have open, and no longer once they
are made a user again and need not.

## Account

All are under `/api/v1/account`, for the signed-in person. An API key gets `403` on every one,
and on `GET /auth/session`.

| Request | Success | Errors |
| --- | --- | --- |
| `GET /account` | `200` `Account` | |
| `PUT /account/avatar` | `200` `User`; body `image/png` | `422` |
| `DELETE /account/avatar` | `200` `User` | |
| `PUT /account/password` | `204`; body `{password, new_password}` | `422`, `429` |
| `POST /account/two-factor/setup` | `200` `TwoFactorSetup`; body `{password}` | `409 conflict`, `422`, `429` |
| `POST /account/two-factor/enable` | `200` `RecoveryCodes`; body `{code}` | `409 conflict`, `422`, `429` |
| `POST /account/two-factor/recovery-codes` | `200` `RecoveryCodes`; body `{password}` | `409 conflict`, `422`, `429` |
| `POST /account/two-factor/disable` | `204`; body `{password}` | `409 conflict`, `422`, `429` |
| `GET /account/sessions` | `200`, list of `Session`, latest used first | |
| `DELETE /account/sessions` | `204`; ends all but this one | |
| `DELETE /account/sessions/{id}` | `204` | `404` |
| `GET /account/api-keys` | `200`, list of `ApiKey` | |
| `POST /account/api-keys` | `201` `ApiKeyCreated`; body `{password, name, permissions, scopes, server_ids, admin, allowed_ips, expires_at}` | `409 conflict`, `422`, `429` |
| `DELETE /account/api-keys/{id}` | `204` | `404` |

**Picture.** The body is a square PNG of at most 512 by 512 pixels and 512 KiB, else `422` on `avatar`. It is
decoded and written anew, so nothing else in the file is kept. `avatar` on a `User`, and on a server's member,
is the picture's address, `/api/v1/users/{id}/avatar?v=HASH`, or null. `GET` on it answers the PNG to anyone
signed in, API keys included, or `404`. With the hash of the picture as it is, it is
`private, max-age=31536000, immutable`, otherwise `no-cache`.

**Password again.** Where the body has `password`, it is the current one. A wrong one is a `422` on
`password` and counts in the limits for failed sign-ins.

**Changing the password** ends every other session of the account and voids a reset link that was not used. API
keys and SFTP passwords stay.

**Setting up two-factor.** `setup` answers with the secret in base32, an `otpauth://` address and the QR code
as rows of `0` and `1`. Nothing changes until `enable` gets a right code from it; a wrong one is a `422` on
`code`. Enabling it ends the account's other sessions that still had to set it up. A setup that is not finished within 10 minutes, or is begun again, is void. `setup` is a `409` when
two-factor is already on. `disable` is a `409` for someone who must use it. Recovery codes are shown once, and
new ones replace the old.

## API keys

A key is `kg_` and 43 characters of base64url, 32 random bytes. It is shown once, when it is made. The panel
stores its SHA-256 and first characters. It is sent as `Authorization: Bearer kg_…`.

A request with an `Authorization: Bearer` header is judged by it alone: cookies are ignored, and no `Origin` is
needed. One that holds no valid key, or a second such header, is `401 unauthenticated`. Other schemes, such as
the `Basic` of a proxy in front of the panel, count as no header at all: the cookie and the `Origin` decide.
Failures count by address, in the limits for sign-ins.

A key can do what its owner can do at that moment, and of that only:

- `permissions`: on servers, those named here
- `scopes`: what it may do that is not on one server, none when left out: `servers.create` makes servers within its
  owner's [budget](self-service.md), and `servers.resize` changes the limits of their own servers. An admin's key
  makes servers with `admin` instead. A key with `server_ids` makes none. Deleting one's own server needs
  `server.delete` in `permissions`. No key reads or changes budgets.
- `server_ids`: on these servers only, or on all when null. Others are `404`. A list has 1 to 100 servers that
  the key could reach without it, repeats aside; anything else is a `422` on `server_ids`, which does not say
  whether a server exists.
  An admin's key with `admin` and such a list acts as an admin on those servers only: everything under
  `/admin`, and making a server, is `403` for it. Keys that are not admin keys get `404` there, as people do,
  except where every key is refused (below).
- `admin`: whether it acts as an admin, under `/admin`, in making and deleting servers and on servers of
  others. On servers it still does only what `permissions` names, so deleting one needs `server.delete` too,
  and upgrading one `startup.write`.
  Only an admin can make such a key, `422` on `admin` for others, and it stops doing so when they are no
  longer one, or while they must use two-factor and do not. Without it an admin's key reaches only the servers that the person owns or is a member of
- `allowed_ips`: up to 20 addresses or CIDR ranges it may be used from, or anywhere when empty. The client's
  address is found as in [`auth.md`](auth.md). From elsewhere the answer is `401 unauthenticated`, the same as
  for a key that does not exist

`expires_at` is null or up to one year ahead. A person has at most 25 keys. A session that still has to set up
two-factor cannot make keys; the ones made before go on. Revoking a key ends what it has open, consoles and
transfers included, within 5 seconds.

No key makes, sets or deletes an SFTP password: `403`. `GET /servers/{id}/sftp`, which never shows one, needs
`files.sftp` as usual. No key manages people either: `/admin/users`, `/admin/invites` and
`/admin/sign-in-rules` are `403` for every key, whoever owns it, since a key that can reset a password would be worth the whole account.

## Links

Invites and password resets are links that an admin copies and sends. `url` is
`<public URL>/invite#<token>` or `<public URL>/reset-password#<token>`: a browser does not send the part after
`#`, so it reaches no log. The token is 32 random bytes; its SHA-256 is stored. A link works once. One that
does not exist, was used, has expired or was withdrawn is `404`, and which of these is not said. Tries count
by address in the limits for sign-ins.

With `send` the panel emails the link instead, and `url` is null: see [`email.md`](email.md), also for the links
that people ask for themselves and for invites to a server.

| Request | Success | Errors |
| --- | --- | --- |
| `POST /auth/invite` | `200` `{email, expires_at}`; body `{token}` | `404`, `429` |
| `POST /auth/invite/accept` | `200` `SessionInfo` and a session; body `{token, username, password}` | `404`, `409 name_taken`, `409 conflict` when the address has an account by now, `422`, `429` |
| `POST /auth/password-reset` | `200` `{username, expires_at}`; body `{token}` | `404`, `429` |
| `POST /auth/password-reset/accept` | `204`; body `{token, password}` | `404`, `422`, `429` |

A reset ends every session of the account, deletes its API keys, SFTP passwords and SSH keys, and signs nobody in.
Two-factor stays on.

## Users

All are under `/api/v1/admin`, for admins only: `404` for others.

| Request | Success | Errors |
| --- | --- | --- |
| `GET /admin/users` | `200`, page of `UserEntry` with `total`; `role` is `admin` or `user`, `q` part of a name or email | `422` |
| `PATCH /admin/users/{id}` | `200` `UserEntry`; body `{is_admin?, email?}`, see [`email.md`](email.md) | `404`, `409 last_admin`, `409 conflict` |
| `DELETE /admin/users/{id}` | `204` | `404`, `409 last_admin`, `409 user_in_use` |
| `POST /admin/users/{id}/password-reset` | `201` `Link`; an earlier one is void | `404` |
| `DELETE /admin/users/{id}/two-factor` | `204` | `404` |
| `DELETE /admin/users/{id}/sessions` | `204` | `404` |
| `GET /admin/invites` | `200`, list of `Invite` that still work | |
| `POST /admin/invites` | `201` `InviteCreated`; body `{email, is_admin}` | `409 conflict`, `422` |
| `DELETE /admin/invites/{id}` | `204` | `404` |
| `GET /admin/sign-in-rules` | `200` `SignInRules` | |
| `PUT /admin/sign-in-rules` | `200` `SignInRules`; body `{require_two_factor, invite_days}` | `422` |

- The last admin cannot be deleted or made a user, also not by two requests at once.
- Someone who owns servers, backup storage or Cloudflare tokens cannot be deleted: `409 user_in_use`. Deleting ends their sessions, keys,
  memberships and SFTP passwords. What they did stays in the audit log under their name.
- An invite for an address that has an account is a `409`. A second one for the same address replaces the
  first. `invite_days` is 1, 3 (the default) or 7, and holds for links made from then on. A reset link lasts
  one day.
- Removing someone's two-factor is for a lost phone. It also ends their sessions.
- Ending someone's sessions also deletes their API keys, SFTP passwords and SSH keys, so that an admin can shut
  out whoever got in.

`kurogane admin reset-two-factor --username NAME`, or `--all`, does the same at the command line, for when no
admin can sign in or `secret.key` is lost.
