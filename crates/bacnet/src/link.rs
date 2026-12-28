use crate::{Message, codec::too_long};
use std::{
    collections::VecDeque,
    fmt, io,
    net::{SocketAddr, SocketAddrV4, UdpSocket},
    time::{Duration, Instant, SystemTime},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Address {
    Ip(SocketAddrV4),
    Mstp(u8),
    Broadcast,
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ip(a) => a.fmt(f),
            Self::Mstp(mac) => write!(f, "MAC {mac}"),
            Self::Broadcast => f.write_str("Broadcast"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Traffic {
    pub timestamp: SystemTime,
    pub tx: bool,
    pub address: Address,
    pub bytes: Vec<u8>,
}

pub(crate) fn record(history: &mut VecDeque<Traffic>, tx: bool, address: Address, bytes: &[u8]) {
    if history.len() == 256 {
        history.pop_front();
    }
    history.push_back(Traffic {
        timestamp: SystemTime::now(),
        tx,
        address,
        bytes: bytes.to_vec(),
    });
}

pub(crate) enum Transport {
    Udp(UdpSocket, SocketAddrV4),
    Mstp(Box<crate::mstp::Serial>),
}

pub struct Link {
    pub(crate) transport: Transport,
    pub(crate) history: VecDeque<Traffic>,
}

pub(crate) fn npdu(packet: &[u8], mut broadcast: bool) -> Option<&[u8]> {
    let [1, control, data @ ..] = packet else {
        return None;
    };
    let mut body = data;
    // Direct peers only. Permit the global destination on local broadcasts.
    if control & !0x27 != 0 {
        return None;
    }
    if control & 0x20 != 0 {
        let [255, 255, 0, 1..=255, rest @ ..] = body else {
            return None;
        };
        body = rest;
        broadcast = true;
    }
    if broadcast && body.first() != Some(&0x10) {
        return None;
    }
    Some(body)
}

impl Link {
    pub fn udp(bind: SocketAddrV4, broadcast: SocketAddrV4) -> io::Result<Self> {
        let socket = UdpSocket::bind(bind)?;
        socket.set_broadcast(true)?;
        Ok(Self {
            transport: Transport::Udp(socket, broadcast),
            history: VecDeque::new(),
        })
    }

    pub fn local_address(&self) -> io::Result<Address> {
        match &self.transport {
            Transport::Mstp(serial) => Ok(Address::Mstp(serial.mac)),
            Transport::Udp(socket, _) => {
                let SocketAddr::V4(v4) = socket.local_addr()? else {
                    return Err(io::ErrorKind::AddrNotAvailable.into());
                };
                Ok(Address::Ip(v4))
            }
        }
    }
    pub fn max_apdu(&self) -> u16 {
        match &self.transport {
            Transport::Udp(..) => 1476,
            Transport::Mstp(_) => 480,
        }
    }

    pub fn send(&mut self, to: Address, msg: &Message) -> io::Result<()> {
        let apdu = msg.encode()?;
        if apdu.len() > self.max_apdu() as usize {
            return Err(too_long());
        }
        if to == Address::Broadcast && apdu[0] != 0x10 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut packet = vec![1, if apdu[0] == 0 { 4 } else { 0 }];
        packet.extend(apdu);
        match &mut self.transport {
            Transport::Mstp(serial) => serial.queue(to, &packet),
            Transport::Udp(socket, broadcast) => {
                let (function, dest) = match to {
                    Address::Ip(a) => (10, a),
                    Address::Broadcast => (11, *broadcast),
                    _ => return Err(io::ErrorKind::InvalidInput.into()),
                };
                let length = (packet.len() + 4) as u16;
                let mut frame = vec![0x81, function];
                frame.extend(length.to_be_bytes());
                frame.extend(packet);
                socket.send_to(&frame, dest)?;
                record(&mut self.history, true, Address::Ip(dest), &frame);
                Ok(())
            }
        }
    }

    /// Skip traffic for unrelated network services and malformed packets.
    pub fn recv(&mut self, timeout: Duration) -> io::Result<Option<(Address, Message)>> {
        let start = Instant::now();
        while let Some(remaining) = timeout.checked_sub(start.elapsed()) {
            let (address, packet, broadcast) = match &mut self.transport {
                Transport::Mstp(serial) => match serial.poll(&mut self.history)? {
                    Some(packet) => packet,
                    None => continue,
                },
                Transport::Udp(socket, _) => {
                    socket.set_read_timeout(Some(remaining.max(Duration::from_micros(1))))?;
                    let mut frame = [0; 1501];
                    let (n, src) = match socket.recv_from(&mut frame) {
                        Ok((n, SocketAddr::V4(src))) if n < frame.len() => (n, src),
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                            ) =>
                        {
                            return Ok(None);
                        }
                        Err(e) => return Err(e),
                        _ => continue,
                    };
                    let frame = &frame[..n];
                    let address = Address::Ip(src);
                    if socket.local_addr()? == SocketAddr::V4(src) {
                        continue;
                    }
                    record(&mut self.history, false, address, frame);
                    let Some((body, broadcast)) = bvlc(frame) else {
                        continue;
                    };
                    (address, body.to_vec(), broadcast)
                }
            };
            if let Some(apdu) = npdu(&packet, broadcast)
                && apdu.len() <= self.max_apdu() as usize
                && let Ok(msg) = Message::decode(apdu)
            {
                return Ok(Some((address, msg)));
            }
        }
        Ok(None)
    }
}

pub(crate) fn bvlc(frame: &[u8]) -> Option<(&[u8], bool)> {
    let [0x81, function @ (10 | 11), hi, lo, body @ ..] = frame else {
        return None;
    };
    (u16::from_be_bytes([*hi, *lo]) as usize == frame.len()).then_some((body, *function == 11))
}
