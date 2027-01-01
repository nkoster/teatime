#![deny(unsafe_op_in_unsafe_fn)]

mod grants;
mod layout;
mod pty;
mod server;
mod session;
mod socket;
pub mod terminal;

pub use grants::{Grants, SessionGrant};
pub use server::{ServerConfig, serve, serve_with_config, serve_with_grants};

use teatime_protocol::{ErrorCode, Message};

#[derive(Debug)]
struct Fault {
    code: ErrorCode,
    detail: &'static str,
}

impl Fault {
    fn new(code: ErrorCode, detail: &'static str) -> Self {
        Self { code, detail }
    }

    fn gone() -> Self {
        Self::new(ErrorCode::Missing, "session no longer exists")
    }

    fn message(self) -> Message {
        Message::Error {
            code: self.code,
            detail: self.detail.into(),
        }
    }
}
