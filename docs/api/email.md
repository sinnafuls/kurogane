# Email, SSH keys and account activity

Sign-in and errors are in [`auth.md`](auth.md), links in [`accounts.md`](accounts.md).

## Sending email

Admins only, `404` for others, and `403` for every API key.

| Request | Success | Errors |
| --- | --- | --- |
| `GET /admin/email` | `200` `EmailSettings`, or `{enabled: false}` | |
| `PUT /admin/email` | `200`; body `{host, port, security, username, password?, from_address, from_name}` | `422` |
| `DELETE /admin/email` | `204` | |
| `POST /admin/email/test` | `200` `{ok, problem}`; sends to the admin's own address | `409 conflict` when not set up, `429` past 10 in 15 minutes |

- `security` is `tls`, `starttls` or `off`. With either of the first two the certificate is checked, and `starttls`
  never goes on without encryption. `username` and `password` are refused with `off` (`422` on `security`).
- The password is stored encrypted under `secret.key` and never sent back. Changing `host`, `port`, `security` or
  `username` needs it again. `forget-secrets` clears it and the key's start-up check covers it.
- Letters are plain text with a simple HTML part, hold no remote content, and put names people chose in as text.
  No address or subject may hold a line break.
- Letters wait in memory, 100 at most, and are tried three times within ten minutes. A link that did not arrive can
  be made again. Logs name the kind of letter and the outcome, never the address, link or token.

**What is sent**

- `POST /admin/invites` and `POST /admin/users/{id}/password-reset` take `send`. With `true` the link goes out by
  email, and `url` is null in the answer. `409 conflict` when email is not set up.
- `POST /auth/password-reset/request`, body `{email}`, is always `202` and takes the same time whether or not there
  is such an account. A letter goes only to an address that was confirmed (below). It counts in the limits for sign-ins, and one account gets 3 letters an hour at most. Without
  email it is `409 conflict`. Such a link lasts one hour and works like an admin's.
  It leaves a link of an admin as it is, since anyone may ask for one, and using either voids the other.
- `SessionInfo` has `email`, whether the panel can send email. The `401` of `GET /auth/session` has it too, as an
  extra member of the problem, for the sign-in page. No other error does.
- `POST /servers/{id}/member-invites`, body `{email, permissions}`, needs `members.manage`, email, and what adding a
  member needs. `202` whether or not the address has an account: one that has is added at once and told by email, and
  anyone else gets an invite that adds them once they accept. `GET` lists open ones, `DELETE .../{invite}` withdraws
  one. `409 conflict` past 20 open ones for a server, `429` past 20 in an hour for a person. When it is accepted,
  only what the inviter may still grant is given. Removing a member also drops the open invite to their address.
- The link is `<public URL>/invite#<token>` and works through `POST /auth/invite` and `/auth/invite/accept`, as an
  invite of an admin does. A link whose inviter can grant none of it any more is `404`. If the address has an account
  by the time it is accepted, that account becomes the member, the link is spent, nobody is signed in and the answer
  is `409 conflict`, which says to sign in. Both are stored before the answer is sent.

## The address of an account

| Request | Success | Errors |
| --- | --- | --- |
| `PUT /account/email` | `202`; body `{email, password}` | `409 conflict` when email is not set up, `422`, `429` |
| `POST /account/email/confirm` | `202`; sends a link to the address the account has | `409 conflict` when it is confirmed or email is not set up, `429` |
| `DELETE /account/email/pending` | `204`; voids the link that is out | |
| `POST /auth/email` | `200` `{username, email, expires_at}`; body `{token}` | `404`, `429` |
| `POST /auth/email/confirm` | `204`; body `{token}` | `404`, `409 conflict` when another account has the address by now, `429` |
| `PATCH /admin/users/{id}` | also takes `email`; at least one member is needed | `409 conflict` for an address in use, `422` |

- `Account` has `email_confirmed` and `email_pending`, the new address that waits for its link, or null. `UserEntry` has
  `email_confirmed`.
- **Changing it** changes nothing until the link that goes to the new address is used. The link is
  `<public URL>/confirm-email#<token>`, works once, for one day, without a session, and follows the rules for links in
  [`accounts.md`](accounts.md). A newer one voids it, and so do a password reset, a change of the password and an admin
  who changes the address. The answer is `202` also for an address that another account has: that address gets a
  letter saying so, without a link or a name. One person gets 5 of these letters an hour.
- **Once it is used** the address is confirmed, reset links that are out are void, and the old address is told by letter,
  without a link and without the new address. Sessions and keys stay.
- **An admin** can correct an address at once, also without email. It is unconfirmed then, reset links that are out are
  void, and the old address is told if it was confirmed.
- An address is confirmed as well when its invite went out by email: an admin's with `send`, or one to a server. A link that
  an admin copied, `admin create` and a migration confirm nothing.

## SSH keys

For SFTP. They belong to the account and work on every server it may use SFTP on. Only with a session: `403` for
API keys.

| Request | Success | Errors |
| --- | --- | --- |
| `GET /account/ssh-keys` | `200` list of `SshKey` `{id, name, fingerprint, created_at, last_used_at}` | |
| `POST /account/ssh-keys` | `201` `SshKey`; body `{name, public_key, password}` | `409 conflict` for a key the account has already, or past 20; `422`; `429` |
| `DELETE /account/ssh-keys/{id}` | `204` | |

- `ssh-ed25519`, `ecdsa-sha2-nistp256` and `ecdsa-sha2-nistp384` in the OpenSSH format, on one line. RSA keys are a
  `422` that says so: the library for them has an unfixed weakness (RUSTSEC-2023-0071).
- The username is the one for passwords. What a key allows is checked as for a password, at sign-in and every 3
  seconds after. Deleting a key ends its sessions within 5 seconds.
- Whatever deletes someone's API keys and SFTP passwords also deletes their SSH keys: a password reset, and an admin
  ending their sessions.
- A key that is offered and not known does not count as a failed sign-in: clients offer every key they have.
  It counts apart: after 30 keys that would not do from one address in 15 minutes, no key from there is answered
  until they age out, so that offers cannot tell without end who has which key.

## Account activity

`GET /account/activity` is `200`, a page of `AuditEntry` of what the person did, newest first, from everywhere:
signing in, account, keys and servers. Entries are as in the audit log. Failed sign-ins to the account are included.
Only with a session.

## Recorded

In category `sign_in`: `auth.email_confirm`, `auth.password_reset_request` (only for an account that exists). In category `key`:
`ssh_key.create`, `ssh_key.delete`, with target kind `ssh_key`. In category `admin`: `account.email` when a new address is
asked for and `user.email` when an admin sets one, both on the user and without an address in `details`. On `settings`:
`settings.email` and `settings.email_off`. In area `settings` of a server: `member.invite` and
`member.invite_withdraw`, without the address in `details`: the target is the invite and its name the address.
An SSH sign-in is `sftp.login` with `details.key`, the key's name.
