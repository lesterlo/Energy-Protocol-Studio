//! Passive capture via dumpcap on Linux, system libpcap on macOS, or
//! separately installed Npcap on Windows.
use crate::Error;
use std::time::Instant;

/// Only the stable, local `id` may be passed to `Capture::start`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub id: String,
    pub label: String,
}

#[cfg(not(windows))]
pub fn adapters() -> Result<Vec<Adapter>, Error> {
    Ok(interfaces()?
        .into_iter()
        .map(|id| Adapter {
            label: id.clone(),
            id,
        })
        .collect())
}

#[cfg(any(target_os = "macos", windows, test))]
mod reader;
#[cfg(any(target_os = "macos", windows))]
pub use reader::Capture;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::interfaces;
#[cfg(any(windows, test))]
mod windows;
#[cfg(windows)]
pub use windows::{adapters, interfaces};

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const FILTER: &str = "ether proto 0x88b8 or (vlan and ether proto 0x88b8)";
#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
const QUEUE_SIZE: usize = 256;
#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
type Packet = (Instant, Vec<u8>);

#[cfg(target_os = "linux")]
pub use linux::{Capture, interfaces};

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub use unsupported::{Capture, interfaces};

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod unsupported {
    use super::*;

    fn unsupported() -> Error {
        Error("Live GOOSE capture requires Linux with dumpcap, macOS with BPF access or Windows with Npcap".into())
    }

    pub fn interfaces() -> Result<Vec<String>, Error> {
        Err(unsupported())
    }

    pub struct Capture;
    impl Capture {
        pub fn start(_: &str) -> Result<Self, Error> {
            Err(unsupported())
        }
        pub fn try_frame(&self) -> Result<Option<(Instant, Vec<u8>)>, Error> {
            Err(unsupported())
        }
        pub fn dropped(&self) -> u64 {
            0
        }
        pub fn stop(&mut self) {}
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::goose::MAX_FRAME;
    use std::{
        fs,
        io::{self, BufReader, Read},
        process::{Child, Command, Stdio},
        sync::{
            Arc,
            atomic::{AtomicU64, Ordering},
            mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
        },
        thread::{self, JoinHandle},
        time::Duration,
    };

    // Reject dumpcap's special devices, numbers, remote hosts and pipes even
    // if a local interface happens to be named like one of them.
    fn valid_name(name: &str) -> bool {
        !name.starts_with(['-', '.'])
            && !matches!(name, "any" | "lo")
            && name.bytes().any(|b| b.is_ascii_alphabetic())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    }

    pub fn interfaces() -> Result<Vec<String>, Error> {
        let mut names = Vec::new();
        let entries = fs::read_dir("/sys/class/net")
            .map_err(|e| Error(format!("Cannot list network interfaces: {e}")))?;
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            // ARPHRD_ETHER, excluding loopback, tunnels and cooked capture.
            if valid_name(&name)
                && fs::read_to_string(entry.path().join("type")).is_ok_and(|s| s.trim() == "1")
            {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    pub struct Capture {
        child: Child,
        reader: Option<JoinHandle<()>>,
        packets: Receiver<Packet>,
        dropped: Arc<AtomicU64>,
    }

    impl Capture {
        pub fn start(interface: &str) -> Result<Self, Error> {
            if !interfaces()?.iter().any(|name| name == interface) {
                return Err(Error("Select an available Ethernet interface".into()));
            }
            // A single explicit device, classic pcap to stdout, no shell,
            // no files or elevation. -P also works on Wireshark 4.2.
            let mut child = Command::new("dumpcap")
                .args(["-i", interface, "-f", FILTER, "-s", &MAX_FRAME.to_string(),
                       "-P", "-Q", "--update-interval", "10", "-w", "-"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| Error(format!("Cannot launch dumpcap. Check wireshark-common installation and permissions: {e}")))?;
            let output = child.stdout.take().expect("piped dumpcap output");
            let (sender, packets) = mpsc::sync_channel(QUEUE_SIZE);
            let (ready, opened) = mpsc::channel();
            let mut capture = Self {
                child,
                reader: None,
                packets,
                dropped: Arc::default(),
            };
            let dropped = capture.dropped.clone();
            capture.reader = Some(
                thread::Builder::new()
                    .name("goose-pcap".into())
                    .spawn(move || {
                        let mut input = BufReader::new(output);
                        if !ethernet_header(&mut input) {
                            return;
                        }
                        if ready.send(()).is_ok() {
                            let _ = read_packets(&mut input, sender, &dropped);
                        }
                    })
                    .map_err(|e| Error(e.to_string()))?,
            );
            // Even an idle link emits the file header. Bound startup so a
            // failing helper cannot block stop or shutdown indefinitely.
            opened.recv_timeout(Duration::from_secs(2)).map_err(|_| Error(format!(
                "dumpcap could not open {interface}. Check capture permission, interface state and dumpcap version."
            )))?;
            Ok(capture)
        }

        pub fn try_frame(&self) -> Result<Option<Packet>, Error> {
            match self.packets.try_recv() {
                Ok(frame) => Ok(Some(frame)),
                Err(TryRecvError::Empty) => Ok(None),
                Err(TryRecvError::Disconnected) => Err(Error(
                    "dumpcap stopped or returned an invalid Ethernet capture".into(),
                )),
            }
        }

        /// Local queue overflows only. Does not include upstream packet loss.
        pub fn dropped(&self) -> u64 {
            self.dropped.load(Ordering::Relaxed)
        }

        pub fn stop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            if let Some(reader) = self.reader.take() {
                let _ = reader.join();
            }
        }
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            self.stop();
        }
    }

    // Local dumpcap writes native-endian pcap 2.4, with microsecond or
    // nanosecond precision. Expiry uses our monotonic receive clock.
    fn ethernet_header(input: &mut impl Read) -> bool {
        let mut h = [0; 24];
        input.read_exact(&mut h).is_ok()
            && matches!(
                u32::from_ne_bytes(h[0..4].try_into().unwrap()),
                0xa1b2c3d4 | 0xa1b23c4d
            )
            && h[4..6] == 2u16.to_ne_bytes()
            && h[6..8] == 4u16.to_ne_bytes()
            && h[16..20] == (MAX_FRAME as u32).to_ne_bytes()
            && h[20..24] == 1u32.to_ne_bytes()
    }

    fn read_packets(
        input: &mut impl Read,
        sender: SyncSender<Packet>,
        dropped: &AtomicU64,
    ) -> io::Result<()> {
        loop {
            let mut header = [0; 16];
            input.read_exact(&mut header)?;
            let len = u32::from_ne_bytes(header[8..12].try_into().unwrap()) as usize;
            let original = u32::from_ne_bytes(header[12..16].try_into().unwrap()) as usize;
            if len > MAX_FRAME || original < len {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut frame = vec![0; len];
            input.read_exact(&mut frame)?;
            if len < original {
                // Never hand a truncated prefix to the decoder as a complete
                // packet. An empty frame contributes to malformed statistics.
                frame.clear();
            }
            match sender.try_send((Instant::now(), frame)) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    dropped.fetch_add(1, Ordering::Relaxed);
                }
                Err(TrySendError::Disconnected(_)) => return Ok(()),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_explicit_local_ethernet_interfaces() {
            for name in [
                "",
                "lo",
                "any",
                "1",
                "-i",
                "TCP@host:123",
                "/tmp/pipe",
                "rpcap://host/dev",
                "e;sh",
            ] {
                assert!(!valid_name(name));
                assert!(Capture::start(name).is_err());
            }
            assert!(valid_name("enp1s0.100"));
            assert!(valid_name("br-test"));
        }

        #[test]
        fn checks_pcap_header_and_linktype() {
            let mut h = [0; 24];
            h[..4].copy_from_slice(&0xa1b23c4du32.to_ne_bytes());
            h[4..6].copy_from_slice(&2u16.to_ne_bytes());
            h[6..8].copy_from_slice(&4u16.to_ne_bytes());
            h[16..20].copy_from_slice(&(MAX_FRAME as u32).to_ne_bytes());
            h[20..24].copy_from_slice(&1u32.to_ne_bytes());
            assert!(ethernet_header(&mut &h[..]));
            assert!(!ethernet_header(&mut &h[..23]));
            h[20..24].copy_from_slice(&113u32.to_ne_bytes());
            assert!(!ethernet_header(&mut &h[..]));
        }

        #[test]
        fn bounded_queue_skips_truncation_and_counts_overflows() {
            let (tx, rx) = mpsc::sync_channel(2);
            let dropped = AtomicU64::default();
            let mut input = Vec::new();
            for (len, original) in [(2u32, 2u32), (2, 3), (2, 2), (u32::MAX, u32::MAX)] {
                input.extend([0; 8]);
                input.extend(len.to_ne_bytes());
                input.extend(original.to_ne_bytes());
                input.extend([1, 2]);
            }
            assert_eq!(
                read_packets(&mut &input[..], tx, &dropped)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
            assert_eq!(rx.recv().unwrap().1, [1, 2]);
            assert!(rx.recv().unwrap().1.is_empty());
            assert_eq!(dropped.load(Ordering::Relaxed), 1);
        }
    }
}
