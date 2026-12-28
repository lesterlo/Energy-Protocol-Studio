use super::{Fcs, Frame};
use std::{
    fs::File,
    io::{BufReader, Read, Write},
    path::Path,
};

const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_RECORD: u32 = 1522;
const FCS_PRESENT: u32 = 1 << 26;
const FCS_FOUR: u32 = FCS_PRESENT | (2 << 28);

pub(super) struct Capture {
    reader: BufReader<File>,
    remaining: u64,
    little: bool,
    nanos: bool,
    snaplen: u32,
    pub fcs: Fcs,
}

fn word(bytes: &[u8], little: bool) -> u32 {
    let a = bytes[..4].try_into().unwrap();
    if little {
        u32::from_le_bytes(a)
    } else {
        u32::from_be_bytes(a)
    }
}

impl Capture {
    pub fn open(path: &Path, choice: Fcs) -> Result<Self, String> {
        let metadata = path.metadata().map_err(|e| e.to_string())?;
        if !metadata.is_file() {
            return Err("Choose a regular local PCAP file".into());
        }
        let file = File::open(path).map_err(|e| e.to_string())?;
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        if !metadata.is_file() || !(24..=MAX_FILE).contains(&metadata.len()) {
            return Err("Expected a regular PCAP file of 24 bytes to 64 MiB".into());
        }
        let mut reader = BufReader::new(file);
        let mut h = [0; 24];
        reader.read_exact(&mut h).map_err(|e| e.to_string())?;
        let (little, nanos) = match h[..4] {
            [0xd4, 0xc3, 0xb2, 0xa1] => (true, false),
            [0xa1, 0xb2, 0xc3, 0xd4] => (false, false),
            [0x4d, 0x3c, 0xb2, 0xa1] => (true, true),
            [0xa1, 0xb2, 0x3c, 0x4d] => (false, true),
            _ => return Err("Expected classic PCAP 2.4, pcapng is unsupported".into()),
        };
        if h[4..8] != if little { [2, 0, 4, 0] } else { [0, 2, 0, 4] } {
            return Err("Expected PCAP version 2.4".into());
        }
        let snaplen = word(&h[16..], little);
        let network = word(&h[20..], little);
        if snaplen == 0 || network & 0xffff != 1 {
            return Err("Expected an Ethernet capture with nonzero snaplen".into());
        }
        let declared = match network & !0xffff {
            0 => Fcs::Unknown,
            FCS_PRESENT => Fcs::Stripped,
            FCS_FOUR => Fcs::Included,
            _ => return Err("Unsupported PCAP link metadata or FCS size".into()),
        };
        if declared != Fcs::Unknown && choice != Fcs::Unknown && choice != declared {
            return Err("FCS selection conflicts with PCAP metadata".into());
        }
        let fcs = if declared == Fcs::Unknown {
            choice
        } else {
            declared
        };
        Ok(Self {
            reader,
            remaining: metadata.len() - 24,
            little,
            nanos,
            snaplen,
            fcs,
        })
    }

    pub fn next(&mut self) -> Result<Option<(u64, Vec<u8>)>, String> {
        if self.remaining == 0 {
            return Ok(None);
        }
        if self.remaining < 16 {
            return Err("Truncated PCAP record header".into());
        }
        let mut h = [0; 16];
        self.reader.read_exact(&mut h).map_err(|e| e.to_string())?;
        self.remaining -= 16;
        let field = |i| word(&h[i..], self.little);
        let (secs, subsec, len, wire) = (field(0), field(4), field(8), field(12));
        let precision = if self.nanos { 1_000_000_000 } else { 1_000_000 };
        if subsec >= precision {
            return Err("Invalid PCAP timestamp fraction".into());
        }
        if !(14..=MAX_RECORD).contains(&len)
            || len > self.snaplen
            || len != wire
            || u64::from(len) > self.remaining
        {
            return Err("Oversized, truncated or invalid Ethernet record".into());
        }
        let mut raw = vec![0; len as usize];
        self.reader
            .read_exact(&mut raw)
            .map_err(|e| e.to_string())?;
        self.remaining -= u64::from(len);
        Ok(Some((
            u64::from(secs) * 1_000_000_000 + u64::from(subsec) * if self.nanos { 1 } else { 1000 },
            raw,
        )))
    }
}

pub(super) enum Destination {
    NewFile,
    ConfirmedExport,
}

pub(super) fn write<'a>(
    path: &Path,
    fcs: Fcs,
    frames: impl IntoIterator<Item = &'a Frame>,
    destination: Destination,
) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    let flags = match fcs {
        Fcs::Stripped => FCS_PRESENT,
        Fcs::Included => FCS_FOUR,
        Fcs::Unknown => 0,
    };

    let header = [0xa1b23c4d, 0x00040002, 0, 0, MAX_RECORD, 1 | flags];
    tmp.write_all(&header.map(u32::to_le_bytes).concat())
        .map_err(|e| e.to_string())?;
    for f in frames {
        let len = f.raw.len() as u32;
        let record = [
            (f.time_ns / 1_000_000_000) as u32,
            (f.time_ns % 1_000_000_000) as u32,
            len,
            len,
        ];
        tmp.write_all(&record.map(u32::to_le_bytes).concat())
            .and_then(|_| tmp.write_all(&f.raw))
            .map_err(|e| e.to_string())?;
    }
    match destination {
        Destination::NewFile => tmp.persist_noclobber(path),
        Destination::ConfirmedExport => tmp.persist(path),
    }
    .map_err(|e| e.error.to_string())?;
    Ok(())
}

pub fn write_lab_pcap(path: &Path) -> Result<(), String> {
    let frames: Vec<_> = super::lab_scenario().collect();
    write(path, Fcs::Stripped, &frames, Destination::NewFile)
}
