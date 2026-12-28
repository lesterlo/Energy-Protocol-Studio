//! Synthetic DC meter used exclusively in the offline lab and its replay files.
//! DAP status bytes precede the single module. Each channel carries a quality
//! marker followed by a little-endian float. Unused bytes are zero padding.
use super::{Frame, Reading};

pub(super) const IO_BYTES: usize = 40;
const CHANNELS: [(&str, &str); 3] = [
    ("DC voltage", "V"),
    ("DC current", "A"),
    ("Temperature", "°C"),
];
pub(super) const COUNT: usize = CHANNELS.len();
const TAG: &[u8; 4] = b"DEMO";
const FIRST: usize = 3 + TAG.len();
const WIDTH: usize = 5;
const IOPS: usize = FIRST + WIDTH * COUNT;
pub(super) const VALID: u8 = 0xa5;

pub(super) fn encode(data: &mut [u8], values: [f32; COUNT], fault: super::Fault) {
    data[..3].fill(0x80);
    data[3..FIRST].copy_from_slice(TAG);
    for (block, value) in data[FIRST..IOPS]
        .as_chunks_mut::<WIDTH>()
        .0
        .iter_mut()
        .zip(values)
    {
        block[0] = VALID;
        block[1..].copy_from_slice(&value.to_le_bytes());
    }
    data[IOPS] = 0x80;
    match fault {
        super::Fault::InvalidQuality => data[FIRST] = 0,
        super::Fault::BadIops => data[IOPS] = 0,
        _ => {}
    }
}

pub(super) fn matches(data: &[u8], input: bool) -> bool {
    if input {
        &data[3..FIRST] == TAG && data[IOPS + 1..].iter().all(|&b| b == 0)
    } else {
        data[4..].iter().all(|&b| b == 0)
    }
}

pub(super) fn inputs(f: &mut Frame) -> Vec<Reading> {
    let base = f.data_start;
    let provider = base + IOPS;
    f.status.extend(&f.raw[base..base + 3]);
    f.status.push(f.raw[provider]);
    CHANNELS
        .into_iter()
        .enumerate()
        .map(|(i, (name, unit))| {
            let quality = base + FIRST + WIDTH * i;
            let bytes = quality + 1..quality + WIDTH;
            let value = f32::from_le_bytes(f.raw[bytes.clone()].try_into().unwrap());
            Reading {
                name: name.into(),
                unit: unit.into(),
                slot: Some(1),
                sample: f.sample(
                    value.into(),
                    bytes,
                    Some(quality),
                    Some((provider, 0x80)),
                    None,
                ),
            }
        })
        .collect()
}
