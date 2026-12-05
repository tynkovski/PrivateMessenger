//! Authentication: tokens, password hashing, extractors and HTTP handlers.
//!
//! `Auth` / `Admin` are re-exported so the rest of the crate can use them as
//! extractors without knowing the internal layout of this module.

mod extractors;
mod handlers;
mod passwords;
mod tokens;

pub use extractors::{Admin, Auth, authenticate_session, authenticate_token, token_from_headers};
pub use handlers::routes;
pub(crate) use passwords::hash_password_async;
