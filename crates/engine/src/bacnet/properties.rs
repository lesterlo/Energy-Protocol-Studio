//! BACnet object and property metadata for the read-only inspector.
use super::{Property, Reading, Value};

pub const OBJECT_NAME: u32 = 77;
pub const OBJECT_LIST: u32 = 76;
pub const PRESENT_VALUE: u32 = 85;
pub const DEVICE: u16 = 8;

pub fn object_kind(id: u16) -> (&'static str, &'static str) {
    match id {
        0 => ("AI", "Analog Input"),
        1 => ("AO", "Analog Output"),
        2 => ("AV", "Analog Value"),
        3 => ("BI", "Binary Input"),
        4 => ("BO", "Binary Output"),
        5 => ("BV", "Binary Value"),
        DEVICE => ("D", "Device"),
        13 => ("MSI", "Multi-state Input"),
        14 => ("MSO", "Multi-state Output"),
        19 => ("MSV", "Multi-state Value"),
        _ => ("", "Other"),
    }
}

pub fn object_label(kind: u16, instance: u32) -> String {
    let short = object_kind(kind).0;
    if short.is_empty() {
        format!("{kind}:{instance}")
    } else {
        format!("{short}:{instance}")
    }
}

pub fn property_name(id: u32) -> &'static str {
    match id {
        4 => "Active Text",
        28 => "Description",
        46 => "Inactive Text",
        70 => "Model Name",
        74 => "Number of States",
        75 => "Object Identifier",
        OBJECT_LIST => "Object List",
        OBJECT_NAME => "Object Name",
        79 => "Object Type",
        81 => "Out of Service",
        PRESENT_VALUE => "Present Value",
        103 => "Reliability",
        110 => "State Text",
        111 => "Status Flags",
        112 => "System Status",
        117 => "Units",
        121 => "Vendor Name",
        _ => "Property",
    }
}

pub fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "Null",
        Value::Boolean(_) => "Boolean",
        Value::Unsigned(_) => "Unsigned",
        Value::Signed(_) => "Signed",
        Value::Real(_) => "Real",
        Value::Double(_) => "Double",
        Value::Octets(_) => "Octet string",
        Value::String(_) => "Character string",
        Value::Bits(_) => "Bit string",
        Value::Enumerated(_) => "Enumerated",
        Value::Date(_) => "Date",
        Value::Time(_) => "Time",
        Value::ObjectId(_, _) => "Object ID",
    }
}

fn units(id: u32) -> String {
    match id {
        3 => "A",
        5 => "V",
        19 => "kWh",
        27 => "Hz",
        29 => "% RH",
        47 => "W",
        48 => "kW",
        62 => "°C",
        64 => "°F",
        95 => "",
        98 => "%",
        _ => return format!("unit {id}"),
    }
    .into()
}

pub(super) fn common(property: Property, inspect: bool) -> Vec<Property> {
    let mut result = vec![property];
    let mut include = |ids: &[u32]| {
        for &property_id in ids {
            let p = Property {
                property_id,
                array_index: None,
                ..property
            };
            if !result.contains(&p) {
                result.push(p);
            }
        }
    };
    if inspect {
        include(&[OBJECT_NAME, 28, 75, 79]);
    }
    if property.object_type == DEVICE {
        if inspect {
            include(&[70, 121, 112]);
        }
    } else if inspect || property.property_id == PRESENT_VALUE {
        include(&[PRESENT_VALUE, 111, 103]);
        if inspect {
            include(&[81]);
        }
        match property.object_type {
            0..=2 => include(&[117]),
            3..=5 => include(&[4, 46]),
            13 | 14 | 19 => include(&[110]),
            _ => {}
        }
    }
    result
}

fn get(readings: &[Reading], id: u32) -> Option<&[Value]> {
    readings
        .iter()
        .find(|r| r.property.property_id == id && r.property.array_index.is_none())?
        .result
        .as_deref()
        .ok()
}

pub fn quality(readings: &[Reading]) -> String {
    let mut flags = vec![];
    let status = get(readings, 111);
    if let Some([Value::Bits(bits)]) = status
        && bits.len() == 4
    {
        for (flag, name) in bits
            .iter()
            .zip(["Alarm", "Fault", "Overridden", "Out of service"])
        {
            if *flag {
                flags.push(name.to_string());
            }
        }
    } else {
        flags.push("Unknown".into());
    }
    if let Some(values) = get(readings, 103) {
        match values {
            [Value::Enumerated(0)] => {}
            [Value::Enumerated(n)] => flags.push(format!("Reliability {n}")),
            _ => flags.push("Invalid reliability".into()),
        }
    }
    if flags.is_empty() {
        "Good".into()
    } else {
        flags.join(", ")
    }
}

pub fn display_values(values: &[Value]) -> String {
    values
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Render a read with metadata from the same object in this response only.
pub fn display(reading: &Reading, readings: &[Reading]) -> String {
    let values = match &reading.result {
        Ok(v) => v,
        Err(e) => return e.to_string(),
    };
    let p = reading.property;
    let raw = display_values(values);
    if p.property_id == 117
        && let [Value::Enumerated(n)] = values.as_slice()
    {
        return format!("{}   (ID {n})", units(*n)).trim_start().to_owned();
    }
    if p.property_id != PRESENT_VALUE {
        return raw;
    }
    match (p.object_type, values.as_slice()) {
        (0..=2, _) if let Some([Value::Enumerated(id)]) = get(readings, 117) => {
            format!("{raw} {}", units(*id)).trim_end().to_owned()
        }
        (3..=5, [Value::Enumerated(n @ 0..=1)]) => {
            let (text, default) = if *n == 1 {
                (4, "Active")
            } else {
                (46, "Inactive")
            };
            match get(readings, text) {
                Some([Value::String(s)]) => s.clone(),
                _ => default.into(),
            }
        }
        (13 | 14 | 19, [Value::Unsigned(n)]) if *n > 0 => {
            match get(readings, 110).and_then(|v| v.get(*n as usize - 1)) {
                Some(Value::String(s)) => s.clone(),
                _ => raw,
            }
        }
        _ => raw,
    }
}
