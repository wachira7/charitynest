//! Authentication: password hashing and checks, login sessions, and the request
//! extractors that turn an `Authorization: Bearer <token>` header into a signed-in user.

pub mod client_ip;
pub mod extract;
pub mod password;
pub mod pwned;
pub mod session;

pub use client_ip::ClientIp;
pub use extract::{AuthUser, OrgMember, PlatformStaff};
