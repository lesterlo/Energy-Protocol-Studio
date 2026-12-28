//! Read-only template import and mapping from points to bounded Modbus read requests.
mod gateway;
mod register_map;

use super::{
    Exchange, Reply, Request,
    decode::{Format, Value},
};
use std::{fs::File, io::Read, ops::Range, path::Path};

const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Template {
    pub id: String,
    pub name: String,
    pub schema: String,
    pub points: Vec<Point>,
    /// Descriptive reserved ranges, never a source of read requests.
    pub blocks: Vec<Block>,
    pub catalog_digest: Option<String>,
    pub register_map_version: Option<u16>,
}

#[derive(Clone, Debug, Default)]
pub struct Point {
    pub id: String,
    pub name: String,
    pub unit: String,
    pub fc: u8,
    pub address: u16,
    pub format: Format,
    pub source: String,
    pub source_kind: String,
    pub period: Option<String>,
    pub period_label: Option<String>,
    pub attribute: Option<String>,
    pub attribute_index: Option<u16>,
    pub special_register: Option<String>,
    pub compatibility_alias: bool,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub fc: u8,
    pub address: u16,
    pub quantity: u32,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub request: Request,
    pub indices: Vec<usize>,
}

impl Point {
    pub fn quantity(&self) -> u16 {
        if self.fc <= 2 {
            1
        } else {
            self.format.bytes().div_ceil(2) as u16
        }
    }

    fn offset(&self, exchange: &Exchange) -> Result<usize, String> {
        let Request::Read {
            fc,
            address,
            quantity,
        } = exchange.request
        else {
            return Err("Expected a typed read".into());
        };
        let offset = self
            .address
            .checked_sub(address)
            .ok_or("Point precedes read")?;
        if fc != self.fc || u32::from(offset) + u32::from(self.quantity()) > u32::from(quantity) {
            return Err("Point falls outside this read".into());
        }
        Ok(offset as usize)
    }

    pub fn rx_range(&self, exchange: &Exchange) -> Result<Range<usize>, String> {
        let index = self.offset(exchange)?;
        let payload = exchange.data_range().ok_or("No successful reply")?;
        let (offset, width) = if self.fc <= 2 {
            (index / 8, 1)
        } else {
            (index * 2, usize::from(self.quantity()) * 2)
        };
        let start = payload.start + offset;
        if start + width > payload.end {
            return Err("Truncated point data".into());
        }
        Ok(start..start + width)
    }

    /// Bit tables return one normalized byte. Registers retain the exact wire order.
    pub fn wire(&self, exchange: &Exchange) -> Result<Vec<u8>, String> {
        let Reply::Values(values) = exchange.result.as_ref().map_err(Clone::clone)? else {
            return Err("Expected read reply".into());
        };
        if self.fc <= 2 {
            let bit = values.get(self.offset(exchange)?).ok_or("Missing bit")?;
            Ok(vec![*bit as u8])
        } else {
            Ok(exchange.rx[self.rx_range(exchange)?].to_vec())
        }
    }

    pub fn decode(&self, exchange: &Exchange) -> Result<Value, String> {
        self.format.decode(&self.wire(exchange)?)
    }
}

impl Template {
    pub fn load(path: &Path) -> Result<Self, String> {
        let mut bytes = Vec::new();
        if !path.metadata().map_err(|e| e.to_string())?.is_file() {
            return Err("Select a regular JSON file".into());
        }
        File::open(path)
            .map_err(|e| e.to_string())?
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        Self::parse(&bytes)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_BYTES {
            return Err("Register map exceeds 16 MiB".into());
        }
        #[derive(serde::Deserialize)]
        struct Header {
            schema: Option<String>,
        }
        let header: Header =
            serde_json::from_slice(bytes).map_err(|e| format!("Invalid template JSON: {e}"))?;
        match header.schema.as_deref() {
            None => gateway::parse(bytes),
            Some(schema) if register_map::supports(schema) => register_map::parse(bytes, schema),
            Some(_) => Err("Unsupported register map schema".into()),
        }
    }

    pub fn groups(&self, selected: &[usize]) -> Result<Vec<Group>, String> {
        if selected.is_empty() {
            return Err("Select at least one point".into());
        }
        if selected.iter().any(|&i| i >= self.points.len()) {
            return Err("Unknown point index".into());
        }
        let mut indices = selected.to_vec();
        indices.sort_unstable_by_key(|&i| (self.points[i].fc, self.points[i].address, i));
        indices.dedup();
        let mut groups: Vec<Group> = vec![];
        for i in indices {
            let point = &self.points[i];
            let request = Request::Read {
                fc: point.fc,
                address: point.address,
                quantity: point.quantity(),
            };
            request.validate()?;
            // One-past-end can be 65536. Keep entire values in a single request.
            let start = u32::from(point.address);
            let end = start + u32::from(point.quantity());
            if let Some(Group {
                request:
                    Request::Read {
                        fc,
                        address,
                        quantity,
                    },
                indices,
            }) = groups.last_mut()
                && *fc == point.fc
                && start <= u32::from(*address) + u32::from(*quantity)
                && end - u32::from(*address) <= if *fc <= 2 { 2000 } else { 125 }
            {
                *quantity = (*quantity).max((end - u32::from(*address)) as u16);
                indices.push(i);
            } else {
                groups.push(Group {
                    request,
                    indices: vec![i],
                });
            }
        }
        Ok(groups)
    }
}

#[cfg(test)]
mod tests;
