//! Independent desktop Modbus client. Addresses are zero-based wire offsets.
mod codec;
pub mod decode;
pub mod template;
pub use codec::{Reply, Request};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub transport: Transport,
    pub unit: u8,
    pub timeout_ms: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Transport {
    Tcp {
        host: String,
        port: u16,
    },
    Rtu {
        path: String,
        baud: u32,
        data_bits: u8,
        parity: Parity,
        stop_bits: u8,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Parity {
    None,
    Even,
    Odd,
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=60_000).contains(&self.timeout_ms) {
            return Err("Timeout must be 1–60000 ms".into());
        }
        match &self.transport {
            Transport::Tcp { host, port } => {
                if host.trim().is_empty() || *port == 0 {
                    return Err("Specify a TCP host and nonzero port".into());
                }
            }
            Transport::Rtu {
                path,
                baud,
                data_bits,
                stop_bits,
                ..
            } => {
                if !(1..=247).contains(&self.unit) {
                    return Err("RTU requires unit 1–247 (no broadcast)".into());
                }
                if path.trim().is_empty() || path.contains('\0') || *baud == 0 {
                    return Err("Specify a serial port and nonzero baud rate".into());
                }
                if *data_bits != 8 || !matches!(stop_bits, 1 | 2) {
                    return Err("RTU requires 8 data bits and 1 or 2 stop bits".into());
                }
            }
        }
        Ok(())
    }
}

pub fn serial_ports() -> Result<Vec<String>, String> {
    let mut ports: Vec<_> = serialport::available_ports()
        .map_err(|err| err.to_string())?
        .into_iter()
        .map(|p| p.port_name)
        .collect();
    ports.sort();
    ports.dedup();
    Ok(ports)
}

mod session;
mod transport;
pub use session::{Event, Exchange, Session};
