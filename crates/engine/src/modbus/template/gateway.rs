use super::{Point, Template};
use crate::modbus::decode::{Format, Kind, Order};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    id: String,
    display_name: String,
    points: Vec<Definition>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum First {
    HighFirst,
    LowFirst,
}

fn high() -> First {
    First::HighFirst
}
fn fc03() -> u8 {
    3
}
fn one() -> f64 {
    1.
}
fn u16_type() -> String {
    "u16".into()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    id: String,
    display_name: String,
    #[serde(default)]
    unit: String,
    #[serde(default = "fc03")]
    function_code: u8,
    #[serde(default)]
    address: u16,
    #[serde(default = "u16_type", rename = "type")]
    kind: String,
    #[serde(default = "high")]
    word_order: First,
    #[serde(default = "high")]
    byte_order: First,
    #[serde(default)]
    bit_offset: u8,
    #[serde(default)]
    bit_width: u8,
    #[serde(default)]
    length: usize,
    #[serde(default = "one")]
    scale: f64,
    #[serde(default)]
    addend: f64,
    #[serde(default)]
    invalid_raw: Vec<String>,
    #[serde(default)]
    reference: String,
    #[serde(default)]
    functional_constraint: String,
    #[serde(default)]
    quality_reference: String,
    #[serde(default)]
    timestamp_reference: String,
}

fn valid_id(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id != "internal-meter"
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
fn valid_label(s: &str, max: usize) -> bool {
    s.len() <= max && !s.bytes().any(|b| b.is_ascii_control())
}

pub(super) fn parse(bytes: &[u8]) -> Result<Template, String> {
    if bytes.len() > 512 * 1024 {
        return Err("Gateway profile exceeds 512 KiB".into());
    }
    let profile: Profile =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid gateway profile: {e}"))?;
    if !valid_id(&profile.id)
        || !valid_label(&profile.display_name, 128)
        || profile.display_name.trim().is_empty()
    {
        return Err("Invalid gateway profile ID or name".into());
    }
    if !(1..=128).contains(&profile.points.len()) {
        return Err("Gateway profiles require 1–128 points".into());
    }
    let mut ids = HashSet::new();
    let mut points = Vec::new();
    let mut size = r#"{"revision":1,"points":[]}"#.len() + profile.points.len() - 1;
    for (index, def) in profile.points.into_iter().enumerate() {
        if !ids.insert(def.id.clone()) {
            return Err(format!("Duplicate point ID {}", def.id));
        }
        size += serde_json::to_vec(&def).map_err(|e| e.to_string())?.len();
        if size > 128 * 1024 {
            return Err("Gateway revision exceeds 128 KiB".into());
        }
        points.push(
            def.point()
                .map_err(|e| format!("Point {}: {e}", index + 1))?,
        );
    }
    Ok(Template {
        id: profile.id,
        name: profile.display_name,
        schema: "Gateway profile".into(),
        points,
        blocks: vec![],
        catalog_digest: None,
        register_map_version: None,
    })
}

impl Definition {
    fn point(self) -> Result<Point, String> {
        if !valid_id(&self.id)
            || !valid_label(&self.display_name, 128)
            || self.display_name.trim().is_empty()
            || !valid_label(&self.unit, 32)
        {
            return Err("Invalid ID, display name or unit".into());
        }
        if [
            &self.reference,
            &self.functional_constraint,
            &self.quality_reference,
            &self.timestamp_reference,
        ]
        .iter()
        .any(|s| !s.is_empty())
        {
            return Err("IEC references cannot be probed as Modbus".into());
        }
        use First::*;
        let order = match (self.word_order, self.byte_order) {
            (HighFirst, HighFirst) => Order::Abcd,
            (HighFirst, LowFirst) => Order::Badc,
            (LowFirst, HighFirst) => Order::Cdab,
            (LowFirst, LowFirst) => Order::Dcba,
        };
        let kind: Kind = serde_json::from_value(serde_json::Value::String(self.kind))
            .map_err(|_| "Unsupported point type")?;
        let valid_length = match kind {
            Kind::Ascii => (1..=64).contains(&self.length),
            Kind::Bcd => (1..=8).contains(&self.length),
            Kind::U8 | Kind::I8 | Kind::Hex | Kind::Binary | Kind::Utf8 => {
                return Err("Unsupported gateway type".into());
            }
            _ => self.length == 0,
        };
        if !valid_length {
            return Err("Invalid length for point type".into());
        }
        let fc = self.function_code;
        if !(1..=4).contains(&fc) {
            return Err("Only read functions 1–4 are allowed".into());
        }
        if fc <= 2 && (kind != Kind::Bool || order != Order::Abcd || self.bit_offset != 0) {
            return Err("Bit tables require a Boolean with default ordering".into());
        }
        let format = Format {
            kind,
            order,
            length: self.length,
            bit_offset: self.bit_offset,
            bit_width: self.bit_width,
            scale: self.scale,
            addend: self.addend,
            invalid_raw: self.invalid_raw,
        };
        format.validate()?;
        let n = if fc <= 2 { 1 } else { format.bytes() };
        if usize::from(self.address) + n.div_ceil(2) > 65536 {
            return Err("Point exceeds address space".into());
        }
        let mut seen = HashSet::new();
        if format.invalid_raw.len() > 8
            || format.invalid_raw.iter().any(|s| {
                !seen.insert(s)
                    || s.len() != 2 * n
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'A'..=b'F'))
                    || (fc <= 2 && !matches!(s.as_str(), "00" | "01"))
            })
        {
            return Err("Invalid or duplicate canonical raw code".into());
        }
        Ok(Point {
            id: self.id,
            name: self.display_name,
            unit: self.unit,
            fc,
            address: self.address,
            format,
            ..Point::default()
        })
    }
}
