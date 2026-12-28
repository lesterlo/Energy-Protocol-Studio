//! Local test source. No network handles or system time are used.
pub const STREAM_APP_IDS: [u16; 3] = [0x1001, 0x1002, 0x1003];
pub const STREAM_COUNT: usize = STREAM_APP_IDS.len();
const NAMES: [&str; STREAM_COUNT] = ["Trip", "Position", "Alarm"];
const HEARTBEAT_MS: u64 = 500;
const TTL_MS: u32 = 1500;

#[derive(Default)]
pub struct Simulator {
    streams: [Stream; STREAM_COUNT],
}

#[derive(Default)]
struct Stream {
    paused: bool,
    state: u32,
    sequence: u32,
    changed_at: u64,
    due: u64,
}

fn increment(counter: u32) -> u32 {
    counter.wrapping_add(1).max(1)
}

impl Simulator {
    /// Supply monotonic milliseconds since lab start. Emit at most one frame
    /// per stream even after a long delay, without a burst of stale packets.
    pub fn tick(&mut self, now_ms: u64) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        for (index, stream) in self.streams.iter_mut().enumerate() {
            if stream.paused || stream.due > now_ms {
                continue;
            }
            stream.state = stream.state.max(1);
            if stream.sequence == 0 {
                stream.changed_at = now_ms;
            }
            frames.push(encode(index, stream));
            stream.sequence = increment(stream.sequence);
            stream.due = now_ms.saturating_add(HEARTBEAT_MS);
        }
        frames
    }

    pub fn set_paused(&mut self, stream: usize, paused: bool) {
        if let Some(s) = self.streams.get_mut(stream) {
            s.paused = paused;
            s.due = 0;
        }
    }

    pub fn change_state(&mut self, stream: usize) {
        if let Some(s) = self.streams.get_mut(stream) {
            s.state = increment(s.state.max(1));
            s.sequence = 0;
            s.due = 0;
        }
    }

    pub fn skip_sequence(&mut self, stream: usize) {
        if let Some(s) = self.streams.get_mut(stream)
            && s.sequence != 0
        {
            s.sequence = increment(s.sequence);
            s.due = 0;
        }
    }
}

fn tlv(out: &mut Vec<u8>, tag: u8, data: &[u8]) {
    out.push(tag);
    let len = u8::try_from(data.len()).expect("fixed lab dataset fits in 255 bytes");
    if len >= 128 {
        out.push(0x81);
    }
    out.push(len);
    out.extend(data);
}

fn number(out: &mut Vec<u8>, tag: u8, n: u32) {
    // Positive BER integers include a leading zero if their top bit is set.
    let mut bytes = [0; 5];
    bytes[1..].copy_from_slice(&n.to_be_bytes());
    let start = n.leading_zeros().div_ceil(8) as usize;
    tlv(out, tag, &bytes[start..]);
}

fn encode(index: usize, stream: &Stream) -> Vec<u8> {
    let bay = index + 1;
    let name = NAMES[index];
    let mut frame = vec![1, 12, 205, 1, 0, bay as u8, 2, 0, 0, 0, 0, bay as u8];
    if index != 2 {
        frame.extend([0x81, 0, 0x80, 100 + index as u8]);
    }
    frame.extend([0x88, 0xb8]);
    frame.extend(STREAM_APP_IDS[index].to_be_bytes());
    let length_pos = frame.len();
    frame.extend([0, 0, 0x80, 0, 0, 0]); // reserved S-bit marks simulated traffic

    let mut pdu = Vec::new();
    tlv(
        &mut pdu,
        0x80,
        format!("Bay{bay}/LLN0$GO${name}").as_bytes(),
    );
    number(&mut pdu, 0x81, TTL_MS);
    tlv(
        &mut pdu,
        0x82,
        format!("Bay{bay}/LLN0${name}Set").as_bytes(),
    );
    tlv(&mut pdu, 0x83, name.as_bytes());
    // IEC UTC time from a fixed epoch (2025-01-01), 24-bit fraction.
    let seconds = 1_735_689_600u32.wrapping_add((stream.changed_at / 1000) as u32);
    let fraction = ((stream.changed_at % 1000) << 24).div_ceil(1000) as u32;
    let mut timestamp = [0; 8];
    timestamp[..4].copy_from_slice(&seconds.to_be_bytes());
    timestamp[4..7].copy_from_slice(&fraction.to_be_bytes()[1..]);
    timestamp[7] = 0x1f;
    tlv(&mut pdu, 0x84, &timestamp);
    number(&mut pdu, 0x85, stream.state);
    number(&mut pdu, 0x86, stream.sequence);
    tlv(&mut pdu, 0x87, &[255]);
    number(&mut pdu, 0x88, 1);
    tlv(&mut pdu, 0x89, &[0]);
    number(&mut pdu, 0x8a, 3);

    let mut data = Vec::new();
    let active = stream.state.is_multiple_of(2);
    tlv(&mut data, 0x83, &[if active { 255 } else { 0 }]);
    match index {
        0 => number(&mut data, 0x86, stream.state),
        1 => tlv(&mut data, 0x8a, if active { b"Closed" } else { b"Open" }),
        _ => {
            let mut float = vec![8];
            float.extend(if active { 95.0f32 } else { 40.0f32 }.to_be_bytes());
            tlv(&mut data, 0x87, &float);
        }
    }
    tlv(&mut data, 0x91, &timestamp);
    tlv(&mut pdu, 0xab, &data);
    tlv(&mut frame, 0x61, &pdu);
    let len = (frame.len() - length_pos + 2) as u16;
    frame[length_pos..length_pos + 2].copy_from_slice(&len.to_be_bytes());
    frame
}
