//! The API, the node gateway and the admin command, tested from the contracts in `docs/`.
//! Every test gets its own database, so `DATABASE_URL` must point at a server where databases may be created.

mod admin;
mod client_ip;
mod fleet;
mod gateway;
mod login;
mod nodes;
mod origin;
mod rate_limit;
mod sessions;
mod support;
mod surface;
