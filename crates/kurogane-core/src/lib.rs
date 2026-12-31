//! Domain types and rules shared by the Kurogane crates. Nothing here does I/O.

pub mod account;
pub mod address;
pub mod api;
pub mod backups;
pub mod banners;
pub mod branding;
pub mod budgets;
pub mod changes;
pub mod content;
pub mod databases;
pub mod domains;
pub mod error;
pub mod extensions;
pub mod files;
pub mod git;
pub mod history;
pub mod lifecycle;
pub mod migration;
pub mod network;
pub mod notifications;
pub mod permission;
pub mod private_network;
pub mod schedules;
pub mod status;
pub mod user;

pub use error::{ErrorCode, FieldError};
pub use permission::{Access, Permission};
pub use user::{User, avatar_path};
