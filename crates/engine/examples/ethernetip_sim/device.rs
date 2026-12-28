//! A minimal, independent EtherNet/IP responder for the desktop lab.
use std::{
    io::{self, Read, Write},
    net::{TcpStream, UdpSocket},
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Timeout,
    Unsupported,
    Malformed,
    InvalidQuality,
    Disconnect,
}

const NAME: &[u8] = b"EPS Loopback";
const SESSION_VERSION: [u8; 4] = [1, 0, 0, 0];
static NEXT: AtomicU32 = AtomicU32::new(1);

fn response(header: &[u8], session: u32, payload: &[u8]) -> Vec<u8> {
    let mut b = header[..24].to_vec();
    b[2..4].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    b[4..8].copy_from_slice(&session.to_le_bytes());
    b.extend(payload);
    b
}

pub fn announce(socket: &UdpSocket) -> io::Result<()> {
    let mut b = [0; 25];
    let (len, peer) = socket.recv_from(&mut b)?;
    if len == 24 && b[..2] == [0x63, 0] && b[2..12] == [0; 10] && b[20..24] == [0; 4] {
        let mut p = vec![1, 0, 12, 0, 34 + NAME.len() as u8, 0, 1, 0, 0, 2];
        p.extend(socket.local_addr()?.port().to_be_bytes());
        p.extend([127, 0, 0, 1]);
        p.extend([0; 8]);
        p.extend([0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, NAME.len() as u8]);
        p.extend(NAME);
        p.push(3);
        socket.send_to(&response(&b, 0, &p), peer)?;
    }
    Ok(())
}

fn image(sequence: u32, invalid: bool) -> Vec<u8> {
    let step = (sequence % 10) as f32;
    let voltage = 230. + step * 0.25;
    let current = 3. + step * 0.125;
    let mut bytes = b"EPT1".to_vec();
    for (value, quality) in [
        (voltage, 1),
        (current, if invalid { 2 } else { 1 }),
        (voltage * current, 1),
        (50. + step * 0.01, 1),
    ] {
        bytes.extend(value.to_le_bytes());
        bytes.push(quality);
    }
    bytes
}

fn attribute(path: [u32; 3], mode: Mode, sequence: u32) -> Option<Vec<u8>> {
    Some(match path {
        [1, 1, 1 | 2 | 3 | 5] => vec![0, 0],
        [1, 1, 4] => vec![1, 0],
        [1, 1, 6] => vec![0; 4],
        [1, 1, 7] => [&[NAME.len() as u8], NAME].concat(),
        [1, 1, 8] => vec![3],
        [4, 100, 3] if mode != Mode::Unsupported => image(sequence, mode == Mode::InvalidQuality),
        [4, 100, 4] => vec![24, 0],
        [0xf5, 1, 1] | [0xf6, 1, 2] => vec![1, 0, 0, 0],
        [0xf5, 1, 5] => {
            let mut config = vec![1, 0, 0, 127, 0, 0, 0, 255];
            config.resize(22, 0);
            config
        }
        [0xf6, 1, 1] => 1000u32.to_le_bytes().to_vec(),
        [0xf6, 1, 3] => vec![2, 0, 0, 0, 0, 1],
        _ => return None,
    })
}

fn read_path(b: &[u8]) -> Option<[u32; 3]> {
    if b.len() < 18
        || b[..4] != [0; 4]
        || b[6..14] != [2, 0, 0, 0, 0, 0, 0xb2, 0]
        || usize::from(u16::from_le_bytes([b[14], b[15]])) != b.len() - 16
        || b[16] != 0x0e
        || usize::from(b[17]) * 2 != b.len() - 18
    {
        return None;
    }
    let mut path = &b[18..];
    let mut ids = [0; 3];
    for (id, code) in ids.iter_mut().zip([0x20, 0x24, 0x30]) {
        let (value, rest) = match path {
            [tag, v, rest @ ..] if *tag == code => (u32::from(*v), rest),
            [tag, 0, a, b, rest @ ..] if *tag == code + 1 => {
                (u32::from(u16::from_le_bytes([*a, *b])), rest)
            }
            [0x26, 0, a, b, c, d, rest @ ..] if code == 0x24 => {
                (u32::from_le_bytes([*a, *b, *c, *d]), rest)
            }
            _ => return None,
        };
        *id = value;
        path = rest;
    }
    path.is_empty().then_some(ids)
}

pub fn serve(mut stream: TcpStream, mode: Mode) -> io::Result<()> {
    let mut session = 0u32;
    let mut sequence = 0u32;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    loop {
        let mut h = [0; 24];
        stream.set_read_timeout(None)?;
        if stream.read(&mut h[..1])? == 0 {
            return Ok(());
        }
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        stream.read_exact(&mut h[1..])?;
        let len = usize::from(u16::from_le_bytes([h[2], h[3]]));
        if len > 512
            || h[1] != 0
            || h[4..8] != session.to_le_bytes()
            || h[8..12] != [0; 4]
            || h[20..] != [0; 4]
        {
            return Err(io::Error::other("Invalid request header"));
        }
        let mut payload = vec![0; len];
        stream.read_exact(&mut payload)?;
        match h[0] {
            0x65 if session == 0 && payload == SESSION_VERSION => {
                session = NEXT.fetch_add(1, Ordering::Relaxed).max(1);
                stream.write_all(&response(&h, session, &payload))?;
            }
            0x66 if session != 0 && len == 0 => return Ok(()),
            0x6f if session != 0 => {
                let path = read_path(&payload)
                    .ok_or_else(|| io::Error::other("Expected Get_Attribute_Single"))?;
                let assembly = path == [4, 100, 3];
                if assembly {
                    match mode {
                        Mode::Timeout => continue,
                        Mode::Disconnect => return Ok(()),
                        _ => {}
                    }
                }
                let mut p = vec![
                    0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0xb2, 0, 0, 0, 0x8e, 0, 0, 0,
                ];
                if let Some(data) = attribute(path, mode, sequence) {
                    p.extend(data);
                } else {
                    p[18] = 0x14;
                }
                if assembly {
                    sequence = sequence.wrapping_add(1);
                }
                let len = (p.len() - 16) as u16 + u16::from(assembly && mode == Mode::Malformed);
                p[14..16].copy_from_slice(&len.to_le_bytes());
                stream.write_all(&response(&h, session, &p))?;
            }
            _ => return Err(io::Error::other("Unsupported command or session state")),
        }
    }
}
