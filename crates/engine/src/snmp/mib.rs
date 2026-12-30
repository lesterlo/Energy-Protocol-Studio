//! Offline MIB catalog for the read-only SNMP manager.

use super::{Oid, Value, VarBind, parse_oid};
pub use async_snmp::mib_support::Kind;
use async_snmp::mib_support::{self, Access, Loader, Mib, source};
use std::{collections::BTreeMap, fs::File, io::Read, path::PathBuf};

const MAX_FILES: usize = 64;
const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_NODES: usize = 50_000;

/// Nodes in module and numeric OID order, including non-readable tree parents.
pub struct Entry {
    pub module: String,
    pub name: String,
    pub oid: Oid,
    pub kind: Kind,
}

pub struct Details<'a> {
    pub description: &'a str,
    pub syntax: String,
    pub units: &'a str,
    pub hint: &'a str,
    pub access: Access,
    pub choices: Vec<(&'a str, i64)>,
}

pub struct NotificationDetails<'a> {
    pub description: &'a str,
    /// Names from the OBJECTS clause, in wire order.
    pub objects: Vec<&'a str>,
}

pub(super) enum Event {
    Unknown,
    Notification,
    Test,
    Started(Oid),
    Quality { metadata: Oid, fresh: bool },
}

// Match individual words in SMI descriptors, including lowerCamelCase.
fn word(name: &str, term: &str) -> bool {
    name.as_bytes()
        .windows(term.len())
        .enumerate()
        .any(|(i, part)| {
            let boundary = |j: usize| {
                name.as_bytes()
                    .get(j)
                    .is_none_or(|b| !b.is_ascii_lowercase())
            };
            part.eq_ignore_ascii_case(term.as_bytes())
                && (i == 0 || boundary(i) || name.as_bytes()[i - 1] == b'-')
                && boundary(i + term.len())
        })
}

impl Details<'_> {
    pub fn readable(&self) -> bool {
        matches!(
            self.access,
            Access::ReadOnly | Access::ReadWrite | Access::ReadCreate
        )
    }
}

#[derive(Default)]
pub struct Catalog {
    mib: Option<Mib>,
    entries: Vec<Entry>,
}

// The in-memory source needs the declared module name, not the filename.
// Only inspect the header here. The SMI parser handles the module itself.
fn module_name(bytes: &[u8]) -> Option<&str> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let mut header = bytes
        .split(|b| *b == b'\n')
        .filter_map(|line| std::str::from_utf8(line).ok())
        .flat_map(|s| s.split("--").step_by(2))
        .flat_map(str::split_ascii_whitespace);
    let name = header.next()?;
    (name.len() <= 128
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && header.next()? == "DEFINITIONS")
        .then_some(name)
}

impl Catalog {
    /// Build a replacement catalog offline. No search paths or implicit file reads.
    pub fn from_files(paths: &[PathBuf]) -> Result<Self, String> {
        if paths.is_empty() || paths.len() > MAX_FILES {
            return Err(format!("Select 1 to {MAX_FILES} MIB files."));
        }
        let mut remaining = MAX_BYTES;
        let mut modules = BTreeMap::new();
        for (i, path) in paths.iter().enumerate() {
            let read_error = |_| format!("Cannot read selected MIB {}.", i + 1);
            if !path.metadata().map_err(read_error)?.is_file() {
                return Err("Only regular MIB files are supported.".into());
            }
            let mut bytes = Vec::new();
            File::open(path)
                .map_err(read_error)?
                .take(remaining + 1)
                .read_to_end(&mut bytes)
                .map_err(read_error)?;
            remaining = remaining
                .checked_sub(bytes.len() as u64)
                .ok_or("The selected MIBs exceed 8 MiB.")?;
            let name = module_name(&bytes)
                .ok_or_else(|| format!("Invalid module header in selected MIB {}.", i + 1))?;
            if modules.contains_key(name) {
                return Err(format!("Duplicate module {name}."));
            }
            modules.insert(name.to_owned(), bytes);
        }
        let mib = Loader::new()
            .modules(modules.keys().cloned())
            .source(source::memory_modules(modules))
            .load()
            .map_err(|_| "MIB parsing failed. Check syntax and select all dependencies.")?;
        for module in mib.user_modules() {
            for import in module.imports() {
                if mib.module(&import.module).is_none()
                    && import
                        .symbols
                        .iter()
                        .any(|s| module.import_source(&s.name).is_none())
                {
                    return Err(format!(
                        "{} requires {}. Load both modules together.",
                        module.name(),
                        import.module
                    ));
                }
            }
        }
        if !mib.unresolved().is_empty() || mib.has_errors() {
            return Err("Unresolved symbols or MIB syntax errors. Check the selected modules and their imports.".into());
        }
        if mib.node_count() > MAX_NODES {
            return Err(format!("The selected MIBs exceed {MAX_NODES} nodes."));
        }
        let mut entries = Vec::new();
        for module in mib.user_modules() {
            for node in module.nodes().filter(|n| !n.name().is_empty()) {
                let oid = Oid::from(node.oid());
                oid.validate_for_wire()
                    .map_err(|_| "A MIB contains an invalid OID.")?;
                entries.push(Entry {
                    module: module.name().into(),
                    name: node.name().into(),
                    kind: node.kind(),
                    oid,
                });
            }
        }
        entries.sort_by(|a, b| a.module.cmp(&b.module).then(a.oid.cmp(&b.oid)));
        Ok(Self {
            mib: Some(mib),
            entries,
        })
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// A notification OID identifies a definition directly, without an instance suffix.
    pub fn notification(&self, oid: &Oid) -> Option<NotificationDetails<'_>> {
        let notification = self
            .mib
            .as_ref()?
            .exact_node_by_oid(&oid.to_mib_oid())?
            .notification()?;
        Some(NotificationDetails {
            description: notification.description(),
            objects: notification.objects().map(|object| object.name()).collect(),
        })
    }

    /// Only project a known notification onto a condition when both the
    /// declared OBJECTS and the received scalar instances agree.
    pub(super) fn event(&self, oid: &Oid, fields: &[VarBind]) -> Result<Event, &'static str> {
        let Some(def) = self
            .mib
            .as_ref()
            .and_then(|mib| mib.exact_node_by_oid(&oid.to_mib_oid()))
            .and_then(|node| node.notification())
        else {
            return Ok(Event::Unknown);
        };
        let mut objects = def.objects();
        let Some(meta) = objects.next() else {
            return Ok(Event::Notification);
        };
        let state = objects.next();
        let name = def.name();
        let test = state.is_none() && word(name, "test");
        let started = state.is_none() && word(name, "agent") && word(name, "started");
        let quality = state.is_some()
            && word(name, "quality")
            && (word(name, "changed") || word(name, "change"));
        if !(test || started || quality)
            || objects.next().is_some()
            || meta.kind() != Kind::Scalar
            || meta.access() != Access::AccessibleForNotify
            || !word(meta.name(), "revision")
            || meta
                .ty()
                .is_none_or(|t| t.effective_base().to_string() != "OCTET STRING")
        {
            return Ok(Event::Notification);
        }
        let metadata = Oid::from(meta.node().ok_or("Unresolved revision")?.oid()).child(0);
        let Some((revision, rest)) = fields.split_first() else {
            return Err("Missing revision");
        };
        let Value::OctetString(bytes) = &revision.value else {
            return Err("Expected an octet string revision");
        };
        let len = bytes.len() as u64;
        if revision.oid != metadata
            || bytes.is_empty()
            || !bytes.iter().all(u8::is_ascii_hexdigit)
            || (meta.effective_sizes_constrained()
                && !meta.effective_sizes().iter().any(|r| {
                    r.min.as_u64().is_some_and(|min| min <= len)
                        && r.max.as_u64().is_some_and(|max| max >= len)
                }))
        {
            return Err("Invalid revision instance or value");
        }
        let Some(state) = state else {
            if !rest.is_empty() {
                return Err("Unexpected notification fields");
            }
            return Ok(if test {
                Event::Test
            } else {
                Event::Started(metadata)
            });
        };
        let choices = state.effective_enums();
        let label = |key: &str| {
            choices
                .iter()
                .find(|e| e.label.eq_ignore_ascii_case(key))
                .map(|e| e.value)
        };
        let (Some(raised), Some(cleared)) = (label("unavailable"), label("fresh")) else {
            return Ok(Event::Notification);
        };
        if choices.len() != 2
            || raised == cleared
            || !word(state.name(), "state")
            || state.kind() != Kind::Scalar
            || state.access() != Access::AccessibleForNotify
            || state
                .ty()
                .is_none_or(|t| t.effective_base().to_string() != "Integer32")
        {
            return Ok(Event::Notification);
        }
        let [
            VarBind {
                oid,
                value: Value::Integer(value),
                ..
            },
        ] = rest
        else {
            return Err("Expected a single quality state integer");
        };
        if *oid != Oid::from(state.node().ok_or("Unresolved quality state")?.oid()).child(0)
            || ![raised, cleared].contains(&i64::from(*value))
        {
            return Err("Invalid quality state instance or value");
        }
        Ok(Event::Quality {
            metadata,
            fresh: i64::from(*value) == cleared,
        })
    }

    pub fn details(&self, oid: &Oid) -> Option<Details<'_>> {
        let mib = self.mib.as_ref()?;
        let object = mib.exact_node_by_oid(&oid.to_mib_oid())?.object()?;
        Some(Details {
            description: object.description(),
            syntax: object
                .ty()
                .map(|t| t.effective_base().to_string())
                .unwrap_or_default(),
            units: object.units(),
            hint: object.effective_display_hint(),
            access: object.access(),
            choices: object
                .effective_enums()
                .iter()
                .map(|n| (n.label.as_str(), n.value))
                .collect(),
        })
    }

    /// Never infer a scalar suffix here. GETNEXT and subtree requests may
    /// deliberately target a base node rather than its first instance.
    pub fn resolve(&self, text: &str) -> Result<Oid, String> {
        let text = text.trim();
        if text.is_empty() || text.starts_with(|c: char| c == '.' || c.is_ascii_digit()) {
            return parse_oid(text);
        }
        let mib = self
            .mib
            .as_ref()
            .ok_or("Load a MIB or enter a numeric OID.")?;
        let (name, suffix) = text.split_once('.').unwrap_or((text, ""));
        if text.len() > 1700
            || text.ends_with('.')
            || !suffix.bytes().all(|c| c == b'.' || c.is_ascii_digit())
        {
            return Err("Invalid OID or instance suffix.".into());
        }
        if !name.contains("::") && mib.nodes_by_name(name).len() > 1 {
            return Err("Ambiguous name. Qualify it as MODULE::object.".into());
        }
        let oid = mib_support::resolve_oid(mib, text)
            .map_err(|_| "Unknown MIB name or invalid suffix.")?;
        oid.validate_for_wire()
            .map_err(|_| "Invalid OID arcs or length.")?;
        Ok(oid)
    }

    pub fn name(&self, oid: &Oid) -> String {
        self.mib
            .as_ref()
            .map_or_else(|| oid.to_string(), |mib| mib_support::format_oid(mib, oid))
    }

    pub fn display(&self, oid: &Oid, value: &Value) -> String {
        let Some(mib) = &self.mib else {
            return value.to_string();
        };
        let mut output = mib_support::format_value(mib, oid, value);
        if !value.is_exception()
            && !matches!(value, Value::Null)
            && let Some(object) = mib.lookup_instance(&oid.to_mib_oid()).node().object()
            && !object.units().is_empty()
        {
            output.push(' ');
            output.push_str(object.units());
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const METER: &str = include_str!("../../../../docs/EXAMPLE-METER-MIB.mib");
    const STATE: &str = r#"EXAMPLE-STATE-MIB DEFINITIONS ::= BEGIN
IMPORTS OBJECT-TYPE FROM SNMPv2-SMI measurements FROM EXAMPLE-METER-MIB;
meterState OBJECT-TYPE
    SYNTAX INTEGER { idle(0), active(1) }
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Synthetic state."
    ::= { measurements 7 }
END"#;

    #[test]
    fn numeric_without_modules_and_symbolic_instances_with_metadata() {
        let catalog = Catalog::default();
        let numeric = "1.3.6.1.4.1.32473.1.1.1.0";
        let voltage = catalog.resolve(numeric).unwrap();
        assert_eq!(catalog.resolve(&format!(".{numeric}")), Ok(voltage.clone()));
        assert!(catalog.resolve("meterVoltage.0").is_err());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("example.txt");
        fs::write(&path, METER).unwrap();
        let catalog = Catalog::from_files(&[path]).unwrap();
        assert_eq!(
            catalog.resolve("EXAMPLE-METER-MIB::meterVoltage.0"),
            Ok(voltage.clone())
        );
        assert_eq!(catalog.resolve("meterVoltage.0"), Ok(voltage.clone()));
        assert_eq!(catalog.resolve("measurements.1.0"), Ok(voltage.clone()));
        assert_eq!(catalog.name(&voltage), "EXAMPLE-METER-MIB::meterVoltage.0");
        assert_eq!(catalog.display(&voltage, &Value::Gauge32(2305)), "230.5 V");
        assert_eq!(
            catalog.display(&voltage, &Value::NoSuchInstance),
            "noSuchInstance"
        );
        let entry = catalog
            .entries()
            .iter()
            .find(|e| e.name == "meterVoltage")
            .unwrap();
        assert_eq!(entry.kind, Kind::Scalar);
        assert_eq!(entry.oid.child(0), voltage);
        let details = catalog.details(&entry.oid).unwrap();
        assert_eq!(details.syntax, "Gauge32");
        assert_eq!(details.hint, "d-1");
        assert_eq!(details.access, Access::ReadOnly);
        assert!(details.readable());
        assert!(details.description.contains("RMS voltage"));
        for invalid in [
            "meterVoltage.",
            "meterVoltage..0",
            "meterVoltage.-1",
            "unknown.0",
            "3.2.1",
        ] {
            assert!(catalog.resolve(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn meter_alarm_is_a_notification_with_ordered_notify_only_fields() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("example.mib");
        fs::write(&file, METER).unwrap();
        let catalog = Catalog::from_files(&[file]).unwrap();
        let alarm = catalog.resolve("EXAMPLE-METER-MIB::meterAlarm").unwrap();
        assert_eq!(alarm.to_string(), "1.3.6.1.4.1.32473.1.0.1");
        assert!(catalog.details(&alarm).is_none());
        assert!(catalog.notification(&alarm.child(0)).is_none());
        assert!(
            catalog
                .entries()
                .iter()
                .any(|e| e.oid == alarm && e.kind == Kind::Notification)
        );
        let notification = catalog.notification(&alarm).unwrap();
        assert!(notification.description.contains("terminal clear"));
        let names = [
            "alarmCode",
            "alarmOccurrenceId",
            "alarmResource",
            "alarmSeverity",
            "alarmState",
            "alarmSequence",
            "alarmTimestamp",
            "alarmMessage",
            "alarmMeasurement",
            "alarmThreshold",
        ];
        assert_eq!(notification.objects, names[..8]);
        for (i, name) in names.iter().enumerate() {
            let base = catalog.resolve(name).unwrap();
            assert_eq!(base.to_string(), format!("1.3.6.1.4.1.32473.1.3.{}", i + 1));
            assert!(catalog.notification(&base).is_none());
            let details = catalog.details(&base).unwrap();
            assert_eq!(details.access, Access::AccessibleForNotify);
            assert!(!details.readable());
        }
        let severity = catalog.resolve("alarmSeverity.0").unwrap();
        assert_eq!(
            catalog.display(&severity, &Value::Integer(5)),
            "information(5)"
        );
        let state = catalog.resolve("alarmState.0").unwrap();
        assert_eq!(catalog.display(&state, &Value::Integer(2)), "cleared(2)");
    }

    #[test]
    fn imports_use_selected_modules_only_and_enums_are_decoded() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state.mib");
        let meter = dir.path().join("EXAMPLE-METER-MIB.mib");
        fs::write(&meter, METER).unwrap();
        fs::write(&state, STATE).unwrap();
        let error = Catalog::from_files(std::slice::from_ref(&state))
            .err()
            .unwrap();
        assert!(error.contains("EXAMPLE-METER-MIB"), "{error}");
        let catalog = Catalog::from_files(&[state, meter]).unwrap();
        let oid = catalog.resolve("meterState.0").unwrap();
        let state = catalog.resolve("meterState").unwrap();
        assert_eq!(
            catalog.details(&state).unwrap().choices,
            [("idle", 0), ("active", 1)]
        );
        assert_eq!(catalog.display(&oid, &Value::Integer(1)), "active(1)");
    }

    #[test]
    fn malformed_duplicate_and_oversized_inputs_fail_without_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.mib");
        for data in ["", "BAD-MIB DEFINITIONS ::= BEGIN broken OBJECT-TYPE"] {
            fs::write(&file, data).unwrap();
            let error = Catalog::from_files(std::slice::from_ref(&file))
                .err()
                .unwrap();
            assert!(!error.contains("sample.mib"));
        }
        fs::write(&file, METER).unwrap();
        assert!(Catalog::from_files(&[file.clone(), file.clone()]).is_err());
        File::create(&file).unwrap().set_len(MAX_BYTES + 1).unwrap();
        assert!(Catalog::from_files(&[file]).is_err());
    }
}
