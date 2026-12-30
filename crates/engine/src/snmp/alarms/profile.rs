//! Scalar instances from the synthetic EXAMPLE-METER-MIB alarm profile.
use super::super::{Oid, Value, VarBind};
use time::{Date, Month};

pub(super) const METER_ALARM: &[u32] = &[1, 3, 6, 1, 4, 1, 32473, 1, 0, 1];
const FIELDS: &[u32] = &[1, 3, 6, 1, 4, 1, 32473, 1, 3];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Severity {
    Critical,
    Major,
    Minor,
    Warning,
    Information,
}

impl Severity {
    pub const ALL: [Self; 5] = [
        Self::Critical,
        Self::Major,
        Self::Minor,
        Self::Warning,
        Self::Information,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Critical => "Critical",
            Self::Major => "Major",
            Self::Minor => "Minor",
            Self::Warning => "Warning",
            Self::Information => "Information",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Revision {
    Sequence { code: i32, sequence: u32 },
    Uptime { oid: Oid, ticks: u32, metadata: Oid },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub revision: Revision,
    pub id: String,
    pub resource: String,
    pub severity: Severity,
    pub cleared: bool,
    pub timestamp: String,
    pub message: String,
    pub measurement: Option<i32>,
    pub threshold: Option<i32>,
}

type Invalid = &'static str;

fn display_string(value: &Value, size: std::ops::RangeInclusive<usize>) -> Result<String, Invalid> {
    if let Value::OctetString(data) = value
        && size.contains(&data.len())
        && data.iter().all(|b| (0x20..=0x7e).contains(b))
    {
        return Ok(String::from_utf8_lossy(data).into_owned());
    }
    Err("Invalid alarm DisplayString")
}

fn timestamp(value: &Value) -> Option<String> {
    let Value::OctetString(data) = value else {
        return None;
    };
    let &[
        hi,
        lo,
        m,
        d,
        hour @ 0..=23,
        min @ 0..=59,
        sec @ 0..=60,
        tenth @ 0..=9,
        b'+',
        0,
        0,
    ] = data.as_ref()
    else {
        return None;
    };
    let year = u16::from_be_bytes([hi, lo]);
    // RFC 2579 uses a two-octet year and permits a leap second.
    // The Gregorian leap-year cycle repeats every 400 years.
    Date::from_calendar_date(i32::from(year % 400), Month::try_from(m).ok()?, d).ok()?;
    Some(format!(
        "{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}.{tenth}Z"
    ))
}

fn integer(value: &Value) -> Result<i32, Invalid> {
    match value {
        Value::Integer(n) => Ok(*n),
        _ => Err("Expected an alarm Integer32"),
    }
}

pub(super) fn decode(fields: &[VarBind]) -> Result<Snapshot, Invalid> {
    let [
        code,
        id,
        resource,
        severity,
        state,
        sequence,
        time,
        message,
        optional @ ..,
    ] = fields
    else {
        return Err("Missing required alarm fields");
    };
    if optional.len() > 2 {
        return Err("Too many alarm fields");
    }
    let mut measurement = None;
    let mut threshold = None;
    for (i, field) in fields.iter().enumerate() {
        match field.oid.arcs().strip_prefix(FIELDS) {
            Some(&[n, 0]) if i < 8 && n as usize == i + 1 => {}
            Some(&[9, 0]) if i == 8 => measurement = Some(integer(&field.value)?),
            Some(&[10, 0]) if i >= 8 && threshold.is_none() => {
                threshold = Some(integer(&field.value)?)
            }
            _ => return Err("Unexpected alarm field, order or instance"),
        }
    }
    let Value::Integer(code @ 1..) = code.value else {
        return Err("Invalid alarm code");
    };
    let Value::Gauge32(sequence @ 1..) = sequence.value else {
        return Err("Invalid alarm sequence");
    };
    let severity = match integer(&severity.value)? {
        1 => Severity::Critical,
        2 => Severity::Major,
        3 => Severity::Minor,
        4 => Severity::Warning,
        5 => Severity::Information,
        _ => return Err("Invalid alarm severity"),
    };
    let cleared = match integer(&state.value)? {
        1 => false,
        2 => true,
        _ => return Err("Invalid alarm state"),
    };
    Ok(Snapshot {
        revision: Revision::Sequence { code, sequence },
        id: display_string(&id.value, 1..=64)?,
        resource: display_string(&resource.value, 1..=64)?,
        severity,
        cleared,
        timestamp: timestamp(&time.value).ok_or("Expected a UTC alarm timestamp")?,
        message: display_string(&message.value, 0..=255)?,
        measurement,
        threshold,
    })
}
