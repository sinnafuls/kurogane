//! The API and admin command, tested from `docs/api/auth.md`. Every test gets its own
//! database, so `DATABASE_URL` must point at a server where databases may be created.

mod admin;
mod client_ip;
mod login;
mod origin;
mod rate_limit;
mod sessions;
mod support;
mod surface;
