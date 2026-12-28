use super::Adapter;

// Only canonical local NPF device paths are accepted, including on refresh.
// AdapterName is the brace-delimited interface GUID, independent of the alias.
fn adapter(guid: &str, name: &str) -> Option<Adapter> {
    let inner = guid.strip_prefix('{')?.strip_suffix('}')?;
    if inner.len() != 36
        || !inner.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
    {
        return None;
    }
    let id = format!(r"\Device\NPF_{guid}");
    let label = if name.trim().is_empty() {
        id.clone()
    } else {
        name.trim().replace(['\r', '\n'], " ")
    };
    Some(Adapter { id, label })
}

#[cfg(windows)]
use super::{Error, FILTER, reader::Capture};
#[cfg(windows)]
use crate::{ffi, goose::MAX_FRAME};

#[cfg(windows)]
pub fn adapters() -> Result<Vec<Adapter>, Error> {
    let mut list: Vec<_> = ffi::npcap_adapters()?
        .into_iter()
        .filter_map(|a| adapter(&a.guid, &a.name))
        .collect();
    list.sort_by(|a, b| a.label.cmp(&b.label).then(a.id.cmp(&b.id)));
    Ok(list)
}

#[cfg(windows)]
pub fn interfaces() -> Result<Vec<String>, Error> {
    Ok(adapters()?.into_iter().map(|a| a.id).collect())
}

// SAFETY: Capture is opened on the monitor worker, then uniquely moved
// to one reader thread. Only that thread ever reads or closes the handle.
#[cfg(windows)]
unsafe impl Send for ffi::NpcapReader {}

#[cfg(windows)]
impl Capture {
    pub fn start(interface: &str) -> Result<Self, Error> {
        if !interfaces()?.iter().any(|id| id == interface) {
            return Err(Error("Select an available Ethernet interface".into()));
        }
        let mut reader = ffi::open_npcap(interface, FILTER, MAX_FRAME as i32)?;
        let mut buf = [0; MAX_FRAME];
        Self::spawn(move || {
            let len = reader.pin_mut().read_frame(&mut buf)?;
            Ok(match len {
                0 => None,
                -1 => Some(Vec::new()), // truncated or malformed packet
                n => Some(buf[..n as usize].to_vec()),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_guid_adapters_with_stable_ids() {
        let guid = "{FC2F0C13-2e48-4B46-a736-E116C080A440}";
        let a = adapter(guid, "Ethernet 2").unwrap();
        assert_eq!(a.id, format!(r"\Device\NPF_{guid}"));
        assert_eq!(a.label, "Ethernet 2");
        assert_eq!(adapter(guid, "網路").unwrap().id, a.id);
        assert_eq!(adapter(guid, "").unwrap().label, a.id);
        for bad in [
            "any",
            "NPF_Loopback",
            "rpcap://host",
            &a.id,
            "{}",
            "{FC2F0C13-2e48-4B46-a736-E116C080A44Z}",
            "{FC2F0C13-2e48-4B46-a736-E116C080A440}x",
            "{FC2F0C13_2e48-4B46-a736-E116C080A440}",
        ] {
            assert_eq!(adapter(bad, ""), None);
        }
    }
}
