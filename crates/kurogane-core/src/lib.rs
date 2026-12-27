//! Domain types and rules shared by the Kurogane crates. Nothing here does I/O.

pub mod error;
pub mod user;

pub use error::{ErrorCode, FieldError};
pub use user::User;
