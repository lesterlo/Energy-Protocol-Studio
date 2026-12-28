use super::{Error, FILTER, reader::Capture};
use crate::goose::MAX_FRAME;
use pcap::{Device, Linktype};

// macOS numbers both built-in and USB Ethernet adapters as enN.
// Exclude pseudo-devices such as pktap, any, utun and loopback.
fn ethernet_name(name: &str) -> bool {
    name.strip_prefix("en")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

pub fn interfaces() -> Result<Vec<String>, Error> {
    let mut names: Vec<_> = Device::list()
        .map_err(|e| {
            Error(format!(
                "Cannot list macOS capture interfaces. Check /dev/bpf* access: {e}"
            ))
        })?
        .into_iter()
        .filter(|device| !device.flags.is_loopback() && ethernet_name(&device.name))
        .map(|device| device.name)
        .collect();
    names.sort();
    Ok(names)
}

impl Capture {
    pub fn start(interface: &str) -> Result<Self, Error> {
        if !interfaces()?.iter().any(|name| name == interface) {
            return Err(Error("Select an available Ethernet interface".into()));
        }
        let mut handle = pcap::Capture::from_device(interface)
            .and_then(|device| {
                device
                    .promisc(true)
                    .snaplen(MAX_FRAME as i32)
                    .timeout(10)
                    .immediate_mode(true)
                    .open()
            })
            .map_err(|e| {
                Error(format!(
                    "Cannot open {interface}. Check macOS BPF capture permissions (/dev/bpf*) and interface state: {e}"
                ))
            })?;
        if handle.get_datalink() != Linktype::ETHERNET {
            return Err(Error(format!(
                "{interface} does not provide Ethernet frames"
            )));
        }
        handle
            .filter(FILTER, true)
            .map_err(|e| Error(format!("Cannot install GOOSE capture filter: {e}")))?;
        // A BPF read timeout alone need not expire on an idle interface.
        let mut handle = handle
            .setnonblock()
            .map_err(|e| Error(format!("Cannot enable nonblocking capture: {e}")))?;
        Self::spawn(move || match handle.next_packet() {
            Ok(packet) => Ok(Some(frame_bytes(packet.data, packet.header.len))),
            Err(pcap::Error::TimeoutExpired) => Ok(None),
            Err(err) => Err(Error(err.to_string())),
        })
    }
}

// Match dumpcap's empty malformed-frame marker for a truncated capture.
fn frame_bytes(data: &[u8], original: u32) -> Vec<u8> {
    if data.len() != original as usize || data.len() > MAX_FRAME {
        Vec::new()
    } else {
        data.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_numbered_adapters() {
        for name in [
            "lo0",
            "any",
            "pktap",
            "utun1",
            "en",
            "en-1",
            "en0:1",
            "rpcap://host/en0",
            "/tmp/en0",
        ] {
            assert!(!ethernet_name(name));
        }
        assert!(ethernet_name("en0"));
        assert!(ethernet_name("en12"));
    }

    #[test]
    fn offline_filter_accepts_untagged_and_vlan_goose() {
        let handle = pcap::Capture::dead(Linktype::ETHERNET).unwrap();
        let filter = handle.compile(FILTER, true).unwrap();
        let mut frame = [0; 64];
        for (ethertype, expected) in [(0x88b8u16, true), (0x0800, false), (0x88ba, false)] {
            frame[12..14].copy_from_slice(&ethertype.to_be_bytes());
            assert_eq!(filter.filter(&frame), expected);
            frame[12..14].copy_from_slice(&0x8100u16.to_be_bytes());
            frame[16..18].copy_from_slice(&ethertype.to_be_bytes());
            assert_eq!(filter.filter(&frame), expected);
        }
    }

    #[test]
    fn truncation_is_an_empty_marker() {
        assert!(frame_bytes(&[1], 2).is_empty());
        assert_eq!(frame_bytes(&[2], 1), [2]);
    }
}
