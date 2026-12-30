//! Read-only UDP manager, notification listener and alarm tracking.
pub mod alarms;
pub mod listener;
pub mod mib;

pub use async_snmp::{AuthProtocol, Oid, PrivProtocol, SecurityLevel, Value, VarBind};

/// Accept dotted decimal notation, with or without a leading dot.
pub fn parse_oid(text: &str) -> Result<Oid, String> {
    let text = text.trim();
    if text.len() > 1408 || !text.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        return Err("Expected a numeric OID".into());
    }
    let oid = Oid::parse(text).map_err(|_| "Invalid numeric OID")?;
    oid.validate_for_wire()
        .map_err(|_| "Invalid OID arcs or length")?;
    Ok(oid)
}

mod manager;
mod worker;
pub use manager::{Config, Frame, LIMIT, Operation, Session, Version, Watch};
