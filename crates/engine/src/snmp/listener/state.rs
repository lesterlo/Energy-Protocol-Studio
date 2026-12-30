//! Stable USM identity and boots. Hold the file lock for the engine lifetime.
use async_snmp::{
    AuthoritativeEngine, LocalEngine, PersistedAuthoritativeEngine, generate_engine_id,
};
use crc::{CRC_32_ISO_HDLC, Crc};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::Path,
};

const ID: usize = 17; // async-snmp generated ID length
const BODY: usize = ID + 4;
const RECORD: usize = BODY + 4;
const CRC: Crc<u32> = Crc::<u32>::new(&CRC_32_ISO_HDLC);

pub(super) fn load(dir: &Path) -> Result<LocalEngine, &'static str> {
    const STORAGE: &str = "Cannot store SNMPv3 listener engine state";
    const INVALID: &str = "Invalid SNMPv3 listener engine state";
    fs::create_dir_all(dir).map_err(|_| STORAGE)?;
    let path = dir.join("snmp-listener.engine");
    let mut options = File::options();
    options.read(true).write(true);
    let (mut file, fresh) = match options.create_new(true).open(&path) {
        Ok(file) => (file, true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (
            options.create_new(false).open(&path).map_err(|_| STORAGE)?,
            false,
        ),
        Err(_) => return Err(STORAGE),
    };
    file.try_lock()
        .map_err(|_| "SNMPv3 listener engine state is locked or unavailable")?;
    let previous = if fresh {
        None
    } else {
        // A truncated record (even empty) must never reset the boots counter.
        let mut data = [0; RECORD];
        if file.metadata().map_err(|_| INVALID)?.len() != RECORD as u64 {
            return Err(INVALID);
        }
        file.read_exact(&mut data).map_err(|_| INVALID)?;
        if CRC.checksum(&data[..BODY]).to_be_bytes() != data[BODY..] {
            return Err(INVALID);
        }
        let boots = u32::from_be_bytes(data[ID..BODY].try_into().unwrap());
        Some(PersistedAuthoritativeEngine::new(data[..ID].to_vec(), boots).map_err(|_| INVALID)?)
    };
    let persist = move |state: &PersistedAuthoritativeEngine| -> io::Result<()> {
        let mut data = [0; RECORD];
        data[..ID].copy_from_slice(state.engine_id());
        data[ID..BODY].copy_from_slice(&state.engine_boots().to_be_bytes());
        let checksum = CRC.checksum(&data[..BODY]);
        data[BODY..].copy_from_slice(&checksum.to_be_bytes());
        file.rewind()?;
        file.write_all(&data)?;
        file.sync_all()
    };
    let engine = match previous {
        Some(previous) => AuthoritativeEngine::restart(previous, persist),
        None => AuthoritativeEngine::install(generate_engine_id().map_err(|_| STORAGE)?, persist),
    }
    .map_err(|_| STORAGE)?;
    #[cfg(unix)]
    if fresh {
        File::open(dir)
            .and_then(|dir| dir.sync_all())
            .map_err(|_| STORAGE)?;
    }
    LocalEngine::new(engine).map_err(|_| INVALID)
}
