//! Wire DTOs shared by the REST and WebSocket adapters.
//!
//! The crate is split by domain (`auth`, `users`, `chats`, ...) and everything
//! is re-exported at the root, so call sites keep using `messenger_api::Type`.

mod admin;
mod auth;
mod calls;
mod chats;
mod common;
mod e2ee;
mod files;
mod guilds;
mod messages;
mod push;
mod sealed;
mod users;

pub use admin::*;
pub use auth::*;
pub use calls::*;
pub use chats::*;
pub use common::*;
pub use e2ee::*;
pub use files::*;
pub use guilds::*;
pub use messages::*;
pub use push::*;
pub use sealed::*;
pub use users::*;
