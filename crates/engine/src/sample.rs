use crate::{Point, Sample};
use iec61850::{Client, Value};
use std::path::Path;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub fn now() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .expect("system time in RFC3339 range")
}

// UTC Time encodes a 24-bit binary fraction. Preserve the original octets
// separately, including the last byte of clock quality.
fn utc(bytes: [u8; 8]) -> String {
    let seconds = u32::from_be_bytes(bytes[..4].try_into().unwrap());
    let fraction = u32::from_be_bytes([0, bytes[4], bytes[5], bytes[6]]);
    let nanos =
        i128::from(seconds) * 1_000_000_000 + ((i128::from(fraction) * 1_000_000_000) >> 24);
    OffsetDateTime::from_unix_timestamp_nanos(nanos)
        .unwrap()
        .format(&Rfc3339)
        .unwrap()
}

fn sidecar(
    client: &mut Client,
    domain: &str,
    variable: &str,
    suffix: &str,
    value: &Value,
) -> Result<Value, String> {
    let (mut path, attr) = variable.rsplit_once('$').unwrap();
    if attr == suffix {
        return Ok(value.clone());
    }
    // Probe nearest containing objects for q/t even on a direct read before
    // browsing. Cap attempts to keep nested/partial models inexpensive.
    let mut error = String::from("No containing data object");
    for _ in 0..3 {
        let Some((parent, _)) = path.rsplit_once('$') else {
            break;
        };
        if !parent.contains('$') {
            break;
        }
        let name = format!("{path}${suffix}");
        match client.read(domain, &name) {
            Ok(result) => return Ok(result),
            Err(e) => {
                error = format!("{name}: {e}");
                if !client.is_connected() {
                    break;
                }
            }
        }
        path = parent;
    }
    Err(error)
}

pub fn read(client: &mut Client, profile: String, point: Point) -> Result<Sample, String> {
    let (domain, variable) = point.address()?;
    let value = client.read(domain, &variable);
    let mut sample = Sample {
        profile_id: profile,
        observed: now(),
        point: point.clone(),
        kind: String::new(),
        value: String::new(),
        quality: None,
        timestamp: None,
        timestamp_raw: None,
        error: None,
        quality_error: None,
        timestamp_error: None,
    };
    match value {
        Err(e) => sample.error = Some(e.to_string()),
        Ok(value) => {
            sample.kind = value.kind().into();
            sample.value = value.to_string();
            match sidecar(client, domain, &variable, "q", &value) {
                Ok(Value::Quality(q)) => sample.quality = Some(q),
                Ok(_) => sample.quality_error = Some("Expected 13-bit quality".into()),
                Err(e) => sample.quality_error = Some(e),
            }
            match sidecar(client, domain, &variable, "t", &value) {
                Ok(Value::UtcTime(raw)) => {
                    sample.timestamp_raw = Some(raw);
                    sample.timestamp = Some(utc(raw));
                }
                Ok(_) => sample.timestamp_error = Some("Expected UTC time".into()),
                Err(e) => sample.timestamp_error = Some(e),
            }
        }
    }
    Ok(sample)
}

pub(crate) fn safe_cell(text: &str) -> String {
    if text.starts_with(['\t', '\r', '\n']) || text.trim_start().starts_with(['=', '+', '-', '@']) {
        format!("'{text}")
    } else {
        text.to_owned()
    }
}

pub(crate) fn write_csv(
    path: &Path,
    write: impl FnOnce(&mut csv::Writer<&mut tempfile::NamedTempFile>) -> Result<(), String>,
) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    let mut writer = csv::Writer::from_writer(&mut tmp);
    write(&mut writer)?;
    writer.flush().map_err(|e| e.to_string())?;
    drop(writer);
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn export_csv(path: &Path, samples: &[Sample]) -> Result<(), String> {
    write_csv(path, |writer| {
        writer
            .write_record([
                "profile_id",
                "observed",
                "reference",
                "fc",
                "kind",
                "value",
                "quality",
                "timestamp",
                "timestamp_raw",
                "error",
                "quality_error",
                "timestamp_error",
            ])
            .map_err(|e| e.to_string())?;
        for s in samples {
            let raw = s
                .timestamp_raw
                .map(|bytes| Value::UtcTime(bytes).to_string())
                .unwrap_or_default();
            let value = if matches!(
                s.kind.as_str(),
                "Integer" | "Unsigned" | "Float32" | "Float64"
            ) && s.value.parse::<f64>().is_ok()
            {
                s.value.clone()
            } else {
                safe_cell(&s.value)
            };
            writer
                .write_record([
                    safe_cell(&s.profile_id),
                    safe_cell(&s.observed),
                    safe_cell(&s.point.reference),
                    safe_cell(&s.point.fc),
                    safe_cell(&s.kind),
                    value,
                    s.quality.map(|q| q.to_string()).unwrap_or_default(),
                    safe_cell(s.timestamp.as_deref().unwrap_or_default()),
                    raw,
                    safe_cell(s.error.as_deref().unwrap_or_default()),
                    safe_cell(s.quality_error.as_deref().unwrap_or_default()),
                    safe_cell(s.timestamp_error.as_deref().unwrap_or_default()),
                ])
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })
}
