# Sign-in contract

What the auth endpoints do, precisely enough to write tests from. Shapes are in
[`openapi.json`](openapi.json). Every error uses the RFC 9457 problem format
(`application/problem+json`) with a stable `code`.

## Endpoints

| Request | Success | Errors |
| --- | --- | --- |
| `POST /api/v1/auth/login` | `200` with `SessionInfo` and a session cookie | `400 bad_request`, `401 invalid_credentials`, `401 two_factor_required`, `401 invalid_code`, `403 origin_mismatch`, `408 request_timeout`, `415 unsupported_media_type`, `422 validation_failed`, `429 rate_limited` |
| `POST /api/v1/auth/logout` | `204`, cookie cleared, session row deleted. Also `204` when not signed in | `403 origin_mismatch` |
| `GET /api/v1/auth/session` | `200` with `SessionInfo` | `401 unauthenticated` |

## Rules

**Credentials.** `login` is a username or an email address, matched without regard to case,
with surrounding spaces removed. An unknown name and a wrong password give identical `401`
responses and take similar time (the panel verifies against a dummy hash). `login` must be 1 to
254 characters after trimming and `password`, which is never trimmed, 1 to 1024; otherwise `422`
with one entry per bad field. A body that is not JSON, lacks a field or has a value of the wrong
type gets `400`. A body that has not fully arrived after 30 seconds gets `408`.

**Passwords.** New passwords are 12 to 1024 characters, not trimmed, stored as Argon2id.
Hashing runs off the async threads and with limited concurrency.

**Cookie.** Name `__Host-kurogane_session`; attributes `HttpOnly; Secure; SameSite=Lax; Path=/`
and `Max-Age=2592000` (30 days, the longest a session can last). It is set only at sign-in; the
server enforces the shorter idle limit. If a request carries several cookies with this name, the
first well-formed one is used. The value is 32 random bytes, base64url without padding. The
database holds only the SHA-256 of the value's text as sent, not of the decoded bytes. Each
sign-in creates a new session, and signing in while holding a session ends the old one.

**Lifetime.** A session ends 7 days after it was last used and never lasts more than 30 days.
`last_seen_at`, `last_ip`, `user_agent` and `expires_at` are refreshed at most once a minute.
Expired sessions count as absent and are deleted periodically.

**Origin.** Every request under `/api` other than `GET`, `HEAD` and `OPTIONS` must have an
`Origin` header exactly equal to the origin of `KUROGANE_PUBLIC_URL`, or it gets `403`
before anything else happens. A missing header is refused.

**Rate limits.** Failed sign-ins are counted over a 15-minute window, in memory:

- 10 per account from one network, so that a stranger elsewhere cannot lock someone out, and 100 per
  account from everywhere. The 100 do not hold for a network that is among those of the account's last 20
  sign-ins, so that many strangers together cannot lock someone out either. A username and its email address share one count. An unknown name counts
  by itself, trimmed and lower-cased by the same rules as the account lookup.
- 30 per client IP. IPv6 addresses count by /64. When 100,000 addresses are being counted, new ones are let
  through uncounted instead of refused; the limits per account still hold. Names that nobody has are
  limited alike. Past 100,000 of them they share counts, so one may be refused before its tenth try.

At the limit, further attempts get `429` with `Retry-After` in seconds, even with the right
password. Attempts in progress count, so parallel requests cannot exceed the limit. A
successful sign-in clears the account's count and does not add to the IP's count. Restarting the
panel clears every count.

**Client IP.** The connection's address. If that is in `KUROGANE_TRUSTED_PROXIES`, the
rightmost `X-Forwarded-For` address that is not a trusted proxy. IPv4-mapped IPv6 addresses
(`::ffff:a.b.c.d`) are treated as the IPv4 address everywhere: in rate limits, in proxy matching
and in `last_ip`.

**Response headers.** Every response, from the API and the web app alike, has
`X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin` and a
`Content-Security-Policy`. The policy includes `default-src 'self'`, `object-src 'none'`,
`base-uri 'self'`, `form-action 'self'` and `frame-ancestors 'none'`, and its `script-src` allows
only `'self'` and hashes, never `'unsafe-inline'` or `'unsafe-eval'`. Responses under `/api` also
have `Cache-Control: no-store`.

Two-factor, API keys and links are in [`accounts.md`](accounts.md). `SessionInfo` says whether two-factor
still has to be set up. A request with an `Authorization: Bearer` header needs no
`Origin`.

## Creating an admin

`kurogane admin create --username NAME --email ADDRESS [--password-stdin]`, with
`DATABASE_URL` set. It applies migrations, then asks for the password twice without showing
it, or reads one line from standard input with `--password-stdin`. A password is never
accepted as an argument. It exits `0` after creating the account. It exits non-zero with a
one-line reason, creating nothing, when the username or email is taken (in any case), the
password is too short, or a value is badly formed.
