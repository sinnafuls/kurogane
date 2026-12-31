//! The Kurogane panel.

pub mod admin;
pub mod api;
pub mod app;
pub mod auth;
mod backups;
pub mod branding;
mod changes;
pub mod config;
pub mod content;
pub mod databases;
pub mod domains;
mod email;
pub mod extensions;
pub mod extract;
mod game;
pub mod gateway;
pub mod git;
pub mod history;
pub mod hub;
mod installed;
mod logshare;
mod migration;
mod moves;
pub mod notifications;
mod outbound;
mod picture;
pub mod problem;
pub mod schedules;
pub mod serve;
mod software;
pub mod supervisor;
pub mod web;

pub use app::{AppState, router};
pub use auth::secrets as secret_key;
pub use config::Config;
pub use problem::Problem;
