use super::{Block, Point, Template};
use crate::modbus::decode::{Format, Kind};
use serde::Deserialize;
use std::collections::HashSet;

// The public format is ept.modbus-register-map.v1. Compatible exporters
// can substitute their own three-letter namespace, never a different version.
pub(super) fn supports(schema: &str) -> bool {
    schema
        .strip_suffix(".modbus-register-map.v1")
        .is_some_and(|vendor| vendor.len() == 3 && vendor.bytes().all(|b| b.is_ascii_lowercase()))
}

#[derive(Deserialize)]
struct Document {
    product: String,
    register_map_version: u16,
    catalog_digest: Option<String>,
    addressing: Addressing,
    registers: Vec<Register>,
    blocks: Vec<Reserved>,
}

#[derive(Deserialize)]
struct Addressing {
    protocol_address_base: u16,
    register_width_bits: u16,
    multiword_order: String,
}

#[derive(Deserialize)]
struct Range {
    function_code: u8,
    function: String,
    table: String,
    #[serde(alias = "base_address")]
    address: u16,
    #[serde(alias = "base_address_hex")]
    address_hex: String,
    last_address: u16,
    last_address_hex: String,
    #[serde(alias = "size_words")]
    words: u32,
}

impl Range {
    fn validate(&self) -> Result<(), String> {
        let table = match self.function_code {
            3 => "holding_registers",
            4 => "input_registers",
            _ => return Err("Register maps require FC03 or FC04".into()),
        };
        if self.table != table || self.function != format!("read_{table}") {
            return Err("Function and table disagree".into());
        }
        if self.address > self.last_address
            || u32::from(self.last_address) - u32::from(self.address) + 1 != self.words
            || self.address_hex != format!("0x{:04X}", self.address)
            || self.last_address_hex != format!("0x{:04X}", self.last_address)
        {
            return Err("Inconsistent register range or hexadecimal address".into());
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Register {
    #[serde(flatten)]
    range: Range,
    data_type: String,
    source: String,
    source_kind: String,
    period: Option<String>,
    period_label: Option<String>,
    attribute: Option<String>,
    attribute_index: Option<u16>,
    special_register: Option<String>,
    #[serde(default)]
    compatibility_alias: bool,
}

impl Register {
    fn point(self) -> Result<Point, String> {
        self.range.validate()?;
        let kind = match self.data_type.as_str() {
            "uint16" => Kind::U16,
            "uint32" => Kind::U32,
            "uint64" => Kind::U64,
            "int32" => Kind::I32,
            "int64" => Kind::I64,
            "float32" => Kind::F32,
            _ => return Err("Unsupported register data type".into()),
        };
        let format = Format {
            kind,
            ..Default::default()
        };
        if self.range.words as usize != format.bytes() / 2 {
            return Err("Register width disagrees with data type".into());
        }
        if self.source.trim().is_empty()
            || !matches!(self.source_kind.as_str(), "measurement" | "special")
        {
            return Err("Invalid register source".into());
        }
        let fc = self.range.function_code;
        let address = self.range.address;
        Ok(Point {
            id: format!("fc{fc:02}-{address}"),
            name: self.source.clone(),
            unit: String::new(),
            fc,
            address,
            format,
            source: self.source,
            source_kind: self.source_kind,
            period: self.period,
            period_label: self.period_label,
            attribute: self.attribute,
            attribute_index: self.attribute_index,
            special_register: self.special_register,
            compatibility_alias: self.compatibility_alias,
        })
    }
}

#[derive(Deserialize)]
struct Reserved {
    #[serde(flatten)]
    range: Range,
    name: String,
}

pub(super) fn parse(bytes: &[u8], schema: &str) -> Result<Template, String> {
    let map: Document =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid register map: {e}"))?;
    if map.addressing.protocol_address_base != 0
        || map.addressing.register_width_bits != 16
        || map.addressing.multiword_order != "high_word_first"
    {
        return Err("Expected zero-based 16-bit registers with high word first".into());
    }
    if map.product.trim().is_empty() || map.registers.is_empty() {
        return Err("Expected product and mapped registers".into());
    }
    let mut points = Vec::new();
    let mut occupied = HashSet::new();
    for (i, register) in map.registers.into_iter().enumerate() {
        let point = register
            .point()
            .map_err(|e| format!("Register {}: {e}", i + 1))?;
        for offset in 0..point.quantity() {
            if !occupied.insert((point.fc, point.address + offset)) {
                return Err(format!("Overlapping mapped register {}", point.id));
            }
        }
        points.push(point);
    }
    let mut blocks = Vec::new();
    for (i, block) in map.blocks.into_iter().enumerate() {
        block
            .range
            .validate()
            .map_err(|e| format!("Reserved block {}: {e}", i + 1))?;
        blocks.push(Block {
            fc: block.range.function_code,
            address: block.range.address,
            quantity: block.range.words,
            name: block.name,
        });
    }
    Ok(Template {
        id: map.product.clone(),
        name: format!("{} v{}", map.product, map.register_map_version),
        schema: schema.into(),
        catalog_digest: map.catalog_digest,
        register_map_version: Some(map.register_map_version),
        points,
        blocks,
    })
}
