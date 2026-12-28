use crate::{Point, Profile};
use std::{collections::HashSet, fs::File, io::ErrorKind, net::Ipv4Addr, path::Path};
use tempfile::NamedTempFile;

impl Point {
    /// Convert a raw IEC 61850 MMS data attribute into a human-readable
    /// reference. Directories, control blocks and service names are skipped.
    pub fn from_mms(domain: &str, variable: &str) -> Option<Self> {
        if !iec61850::readable(domain, variable) {
            return None;
        }
        let (node, path) = variable.split_once('$')?;
        let (fc, path) = path.split_once('$')?;
        Some(Self {
            reference: format!("{domain}/{node}.{}", path.replace('$', ".")),
            fc: fc.to_owned(),
        })
    }

    pub(crate) fn address(&self) -> Result<(&str, String), String> {
        const INVALID: &str = "Use LD/LN.DO.attribute and an ordinary data FC. Controls and service blocks are disabled";
        if self.reference.len() > 126 || self.reference.contains('$') || self.fc.len() != 2 {
            return Err(INVALID.into());
        }
        let (domain, path) = self.reference.split_once('/').ok_or(INVALID)?;
        let (node, path) = path.split_once('.').ok_or(INVALID)?;
        let variable = format!("{node}${}${}", self.fc, path.replace('.', "$"));
        if !iec61850::readable(domain, &variable) {
            return Err(INVALID.into());
        }
        Ok((domain, variable))
    }
}

fn valid_host(host: &str) -> bool {
    if host.parse::<Ipv4Addr>().is_ok() {
        return true;
    }
    let host = host.strip_suffix('.').unwrap_or(host);
    host.len() <= 253
        && host.bytes().any(|c| c.is_ascii_alphabetic())
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

fn validate(profiles: &[Profile]) -> Result<(), String> {
    let mut names = HashSet::new();
    let mut ids = HashSet::new();
    for p in profiles {
        if p.id.is_empty() || !ids.insert(&p.id) {
            return Err("Profile IDs must be unique and nonempty".into());
        }
        if p.name.trim().is_empty()
            || p.name.chars().any(char::is_control)
            || !names.insert(p.name.trim().to_lowercase())
        {
            return Err("Choose a unique, nonempty profile name".into());
        }
        if !valid_host(&p.host) || p.port == 0 {
            return Err("Enter an IPv4 address or DNS hostname and a nonzero port".into());
        }
        if !(100..=60000).contains(&p.connect_ms) || !(100..=60000).contains(&p.request_ms) {
            return Err("Connect and request timeouts must be 100–60000 ms".into());
        }
        if !(100..=3600000).contains(&p.poll_ms) {
            return Err("Polling interval must be 100–3600000 ms".into());
        }
        let mut points = HashSet::new();
        for point in &p.points {
            point.address()?;
            if !points.insert(point) {
                return Err("Duplicate watch point".into());
            }
        }
    }
    Ok(())
}

pub fn load(dir: &Path) -> Result<Vec<Profile>, String> {
    let file = match File::open(dir.join("profiles.json")) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.to_string()),
    };
    let profiles: Vec<Profile> =
        serde_json::from_reader(file).map_err(|e| format!("Invalid profiles.json: {e}"))?;
    validate(&profiles)?;
    Ok(profiles)
}

pub fn store(dir: &Path, profiles: &[Profile]) -> Result<(), String> {
    validate(profiles)?;
    let mut file = NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    serde_json::to_writer_pretty(&mut file, profiles).map_err(|e| e.to_string())?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    file.persist(dir.join("profiles.json"))
        .map_err(|e| e.to_string())?;
    Ok(())
}
