use super::{Frame, Link, demo};

pub(super) const PERIOD_NS: u64 = 16_000_000;
pub(super) const EPOCH_NS: u64 = 1_800_000_000_000_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fault {
    #[default]
    Normal,
    InvalidQuality,
    BadIops,
    InvalidApdu,
    Interrupted,
    Skip,
}

/// Deterministic cyclic frames. The controller returns only consumer status.
/// Pause, timing faults and status faults never affect a physical interface.
pub(super) fn cycle(n: u64, fault: Fault) -> impl Iterator<Item = Vec<u8>> {
    let input = !matches!(fault, Fault::Interrupted | Fault::Skip);
    [
        input.then(|| generate(n, true, fault)),
        Some(generate(n, false, fault)),
    ]
    .into_iter()
    .flatten()
}

fn generate(n: u64, input: bool, fault: Fault) -> Vec<u8> {
    let (src, dst, id) = if input { (2, 1, 0) } else { (1, 2, 1) };
    let mut raw = vec![
        2, 0, 0, 0, 0, dst, 2, 0, 0, 0, 0, src, 0x81, 0, 0xc0, 0, 0x88, 0x92, 0xc0, id,
    ];
    raw.resize(20 + demo::IO_BYTES, 0);
    let data = &mut raw[20..];
    if input {
        let step = ((n / 16) % 8) as f32;
        demo::encode(
            data,
            [24.0 + step * 0.25, 2.5 + step * 0.125, 21.0 + step * 0.5],
            fault,
        );
    } else {
        data[..4].fill(0x80);
    }
    let counter = 0xfe00u16.wrapping_add((n as u16).wrapping_mul(512));
    raw.extend(counter.to_be_bytes());
    raw.extend([
        if input && fault == Fault::InvalidApdu {
            0x31
        } else {
            0x35
        },
        0,
    ]);
    raw
}

/// A short local fixture for reproducible Lab vs Replay comparisons.
pub fn lab_scenario() -> impl Iterator<Item = Frame> {
    (0..32)
        .flat_map(|n| {
            let fault = match n {
                3..=4 => Fault::InvalidQuality,
                7 => Fault::BadIops,
                10 => Fault::InvalidApdu,
                13 => Fault::Skip,
                16..=20 => Fault::Interrupted,
                _ => Fault::Normal,
            };
            cycle(n, fault).map(move |raw| (EPOCH_NS + n * PERIOD_NS, raw))
        })
        .enumerate()
        .map(|(i, (ns, raw))| {
            Frame::parse(
                Link {
                    session: 1,
                    number: i as u64 + 1,
                },
                ns,
                raw,
            )
        })
}
