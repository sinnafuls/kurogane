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
  is such an account. It counts in the limits for sign-ins, and one account gets 3 letters an hour at most. Without
  email it is `409 conflict`; `GET /auth/session` says `email` as a boolean, also to those not signed in. Such a link
  lasts one hour and works like an admin's.
- `POST /servers/{id}/member-invites`, body `{email, permissions}`, needs `members.manage`, email, and what adding a
  member needs. `202` whether or not the address has an account: one that has is added at once and told by email, and
  anyone else gets an invite that adds them once they accept. `GET` lists open ones, `DELETE .../{invite}` withdraws
  one. `409 conflict` past 20 open ones for a server, `429` past 20 in an hour for a person. When it is accepted,
  only what the inviter may still grant is given.

## SSH keys

For SFTP. They belong to the account and work on every server it may use SFTP on. Only with a session: `403` for
API keys.

| Request | Success | Errors |
| --- | --- | --- |
| `GET /account/ssh-keys` | `200` list of `SshKey` `{id, name, fingerprint, created_at, last_used_at}` | |
| `POST /account/ssh-keys` | `201` `SshKey`; body `{name, public_key, password}` | `409 conflict` for a key in use, on any account, or past 20; `422`; `429` |
| `DELETE /account/ssh-keys/{id}` | `204` | |

- `ssh-ed25519`, `ecdsa-sha2-nistp256` and `ecdsa-sha2-nistp384` in the OpenSSH format, on one line. RSA keys are a
  `422` that says so: the library for them has an unfixed weakness (RUSTSEC-2023-0071).
- The username is the one for passwords. What a key allows is checked as for a password, at sign-in and every 3
  seconds after. Deleting a key ends its sessions within 5 seconds.
- Whatever deletes someone's API keys and SFTP passwords also deletes their SSH keys: a password reset, and an admin
  ending their sessions.
- A key that is offered and not known does not count as a failed sign-in: clients offer every key they have.

## Account activity

`GET /account/activity` is `200`, a page of `AuditEntry` of what the person did, newest first, from everywhere:
signing in, account, keys and servers. Entries are as in the audit log. Failed sign-ins to the account are included.
Only with a session.

## Recorded

In category `sign_in`: `auth.password_reset_request` (only for an account that exists). In category `key`:
`ssh_key.create`, `ssh_key.delete`, with target kind `ssh_key`. In category `admin`, on `settings`:
`settings.email` and `settings.email_off`. In area `settings` of a server: `member.invite` and
`member.invite_withdraw`, without the address in `details`: the target is the invite and its name the address.
An SSH sign-in is `sftp.login` with `details.key`, the key's name.
