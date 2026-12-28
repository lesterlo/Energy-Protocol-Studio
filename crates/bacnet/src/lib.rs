//! Local BACnet/IP and MS/TP services using the portable bacnet-stack codecs.
mod bridge;
mod codec;
mod value;
pub use codec::{Error, Message, Property, Reading};
pub use value::Value;
mod client;
mod link;
pub use client::{Client, Device};
pub use link::{Address, Link, Traffic};
mod mstp;
pub use mstp::validate_mstp;
mod traffic;
