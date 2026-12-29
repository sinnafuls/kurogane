//! The API, the node gateway and the admin command, tested from the contracts in `docs/`.
//! Every test gets its own database, so `DATABASE_URL` must point at a server where databases may be created.

mod access;
mod account;
mod admin;
mod audit_actions;
mod audit_log;
mod backups;
mod client_ip;
mod compression;
mod databases;
mod eggs;
mod filenode;
mod files;
mod fleet;
mod gateway;
mod keys;
mod limits;
mod links;
mod login;
mod matrix;
mod members;
mod nodes;
mod origin;
mod people;
mod rate_limit;
mod servers;
mod sessions;
mod sftp;
mod socket;
mod startup;
mod support;
mod surface;
mod templates;
mod transfers;
mod two_factor;
mod users;
