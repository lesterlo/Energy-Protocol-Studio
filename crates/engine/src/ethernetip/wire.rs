//! Encapsulation and CIP wire format. Only direct, unconnected attribute reads.
use super::Device;
use std::net::SocketAddrV4;

pub(super) const HEADER: usize = 24;
pub(super) const MAX_FRAME: usize = 4096;
const LIST: u16 = 0x63;
const REGISTER: u16 = 0x65;
const UNREGISTER: u16 = 0x66;
const SEND_RR: u16 = 0x6f;
const VERSION: [u8; 4] = [1, 0, 0, 0];
// Interface handle, timeout, item count, null address and unconnected data ID.
const CPF: [u8; 14] = [0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0xb2, 0];

fn word(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

fn dword(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn packet(command: u16, session: u32, context: u64, payload: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(HEADER + payload.len());
    b.extend(command.to_le_bytes());
    b.extend((payload.len() as u16).to_le_bytes());
    b.extend(session.to_le_bytes());
    b.extend([0; 4]);
    b.extend(context.to_le_bytes());
    b.extend([0; 4]);
    b.extend(payload);
    b
}

pub(super) fn list(context: u64) -> Vec<u8> {
    // A zero maximum response delay (first two context bytes) selects 2000 ms.
    packet(LIST, 0, context << 16, &[])
}

pub(super) fn register(context: u64) -> Vec<u8> {
    packet(REGISTER, 0, context, &VERSION)
}

pub(super) fn unregister(session: u32) -> Vec<u8> {
    packet(UNREGISTER, session, 0, &[])
}

fn logical(path: &mut Vec<u8>, segment: u8, id: u32) {
    if let Ok(small) = u8::try_from(id) {
        path.extend([segment, small]);
    } else if let Ok(medium) = u16::try_from(id) {
        path.extend([segment + 1, 0]);
        path.extend(medium.to_le_bytes());
    } else {
        path.extend([segment + 2, 0]);
        path.extend(id.to_le_bytes());
    }
}

pub(super) fn get(
    session: u32,
    context: u64,
    class: u16,
    instance: u32,
    attribute: u16,
) -> Vec<u8> {
    let mut data = CPF.to_vec();
    data.extend([0, 0, 0x0e, 0]);
    logical(&mut data, 0x20, class.into());
    logical(&mut data, 0x24, instance);
    logical(&mut data, 0x30, attribute.into());
    data[14] = (data.len() - 16) as u8;
    data[17] = (data[14] - 2) / 2;
    packet(SEND_RR, session, context, &data)
}

pub(super) fn frame_len(header: &[u8]) -> Result<usize, String> {
    let len = HEADER
        + usize::from(word(
            header.get(2..4).ok_or("Truncated encapsulation header")?,
        ));
    if len > MAX_FRAME {
        return Err(format!(
            "Encapsulation frame exceeds {MAX_FRAME} bytes ({len})"
        ));
    }
    Ok(len)
}

fn checked<'a>(request: &[u8], b: &'a [u8]) -> Result<&'a [u8], String> {
    if b.len() != frame_len(b)? {
        return Err("Wrong encapsulation length".into());
    }
    if b[..2] != request[..2] {
        return Err("Unexpected encapsulation command".into());
    }
    if b[12..20] != request[12..20] {
        return Err("Mismatched sender context".into());
    }
    if b[20..24] != [0; 4] {
        return Err("Unexpected encapsulation options".into());
    }
    let status = dword(&b[8..]);
    if status != 0 {
        return Err(format!("Encapsulation status 0x{status:08X}"));
    }
    if word(b) != REGISTER && b[4..8] != request[4..8] {
        return Err("Mismatched session handle".into());
    }
    Ok(&b[HEADER..])
}

pub(super) fn registered(request: &[u8], b: &[u8]) -> Result<u32, String> {
    let payload = checked(request, b)?;
    let handle = dword(&b[4..]);
    if handle == 0 || payload != VERSION {
        return Err("Invalid RegisterSession handle, version or flags".into());
    }
    Ok(handle)
}

pub(super) fn identity(request: &[u8], b: &[u8], address: SocketAddrV4) -> Result<Device, String> {
    let p = checked(request, b)?;
    // Item count, type, length, protocol version, network-order sockaddr_in.
    if p.len() < 40
        || p[..4] != [1, 0, 12, 0]
        || usize::from(word(&p[4..])) != p.len() - 6
        || p[6..10] != [1, 0, 0, 2]
        || p[16..24] != [0; 8]
    {
        return Err("Invalid ListIdentity item".into());
    }
    if p.len() != 40 + usize::from(p[38]) {
        return Err("Invalid ListIdentity product name length".into());
    }
    Ok(Device {
        address,
        vendor: word(&p[24..]),
        device_type: word(&p[26..]),
        product_code: word(&p[28..]),
        major: p[30],
        minor: p[31],
        status: word(&p[32..]),
        serial: dword(&p[34..]),
        name: String::from_utf8_lossy(&p[39..p.len() - 1]).into_owned(),
        state: p[p.len() - 1],
    })
}

#[derive(Debug, PartialEq)]
pub(super) enum Reply<'a> {
    Data(&'a [u8]),
    /// A well-framed service failure keeps the session usable.
    Rejected(String),
}

pub(super) fn attribute<'a>(request: &[u8], b: &'a [u8]) -> Result<Reply<'a>, String> {
    let p = checked(request, b)?;
    if p.len() < 20 || p[..14] != CPF || usize::from(word(&p[14..])) != p.len() - 16 {
        return Err("Invalid SendRRData CPF items or length".into());
    }
    if p[16..18] != [0x8e, 0] {
        return Err("Unexpected CIP service or reserved byte".into());
    }
    let start = 20 + 2 * usize::from(p[19]);
    let data = p.get(start..).ok_or("Truncated CIP additional status")?;
    if p[18] == 0 {
        return Ok(Reply::Data(data));
    }
    let reason = match p[18] {
        0x04 => "Path segment error",
        0x05 => "Path destination unknown",
        0x08 => "Service not supported",
        0x14 => "Attribute not supported",
        0x16 => "Object does not exist",
        _ => "Service failed",
    };
    let mut message = format!("CIP status 0x{:02X} ({reason})", p[18]);
    for w in p[20..start].as_chunks::<2>().0 {
        message.push_str(&format!(" + 0x{:04X}", word(w)));
    }
    Ok(Reply::Rejected(message))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Hand-encoded packets independent of the example server and client encoders.
    const TX: [u8; 48] = [
        0x6f, 0, 24, 0, 0x34, 0x12, 0, 0, 0, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 2, 0, 0, 0, 0, 0, 0xb2, 0, 8, 0, 0x0e, 3, 0x20, 4, 0x24, 100, 0x30, 3,
    ];
    const RX: [u8; 46] = [
        0x6f, 0, 22, 0, 0x34, 0x12, 0, 0, 0, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 2, 0, 0, 0, 0, 0, 0xb2, 0, 6, 0, 0x8e, 0, 0, 0, 0xcd, 0xab,
    ];

    #[test]
    fn explicit_read_and_wide_paths() {
        assert_eq!(get(0x1234, 7, 4, 100, 3), TX);
        assert_eq!(attribute(&TX, &RX), Ok(Reply::Data(&[0xcd, 0xab])));
        assert_eq!(
            &get(1, 1, 0x1234, 0x12345678, 0x100)[38..],
            &[
                16, 0, 0x0e, 7, 0x21, 0, 0x34, 0x12, 0x26, 0, 0x78, 0x56, 0x34, 0x12, 0x31, 0, 0, 1
            ]
        );
        assert_eq!(
            &get(1, 1, 1, 256, 1)[42..],
            &[0x20, 1, 0x25, 0, 0, 1, 0x30, 1]
        );
        let mut rejected = RX;
        rejected[42..44].copy_from_slice(&[0x14, 1]);
        assert!(
            matches!(attribute(&TX,&rejected),Ok(Reply::Rejected(s)) if s.contains("0x14") && s.contains("0xABCD"))
        );
    }

    #[test]
    fn reject_truncation_mismatch_bad_cpf_and_cip() {
        for n in 0..RX.len() {
            assert!(attribute(&TX, &RX[..n]).is_err());
        }
        for i in (0..42).chain([43]) {
            let mut b = RX;
            b[i] ^= 0x80;
            assert!(attribute(&TX, &b).is_err(), "accepted byte {i}");
        }
        assert!(frame_len(&[0, 0, 255, 255]).is_err());
    }

    #[test]
    fn registration_and_discovery() {
        let open = register(9);
        assert_eq!(
            open,
            [
                0x65, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0,
                0
            ]
        );
        let mut reply = open.clone();
        assert!(registered(&open, &reply).is_err());
        reply[4] = 5;
        assert_eq!(registered(&open, &reply), Ok(5));
        reply[24] = 2;
        assert!(registered(&open, &reply).is_err());
        assert_eq!(
            unregister(5),
            [
                0x66, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
        let request = list(42);
        assert_eq!(
            request,
            [
                0x63, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 42, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
        let mut b = [
            0x63, 0, 43, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 42, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 12,
            0, 37, 0, 1, 0, 0, 2, 0xaf, 0x12, 192, 0, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 5, 0, 6, 0, 7,
            0, 8, 9, 0x23, 1, 0x78, 0x56, 0x34, 0x12, 3, b'D', b'U', b'T', 3,
        ];
        let peer = "127.0.0.1:44819".parse().unwrap();
        let d = identity(&request, &b, peer).unwrap();
        assert_eq!(
            (d.address, d.name.as_str(), d.serial, d.status, d.major),
            (peer, "DUT", 0x12345678, 0x123, 8)
        );
        for i in [24, 26, 28, 30, 32, 33, 62] {
            b[i] ^= 1;
            assert!(identity(&request, &b, peer).is_err());
            b[i] ^= 1;
        }
    }
}
