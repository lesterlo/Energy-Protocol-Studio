//! Standalone unit 1 simulator. Deliberately independent of the client's codec.
use std::io::{self, Read, Write};

const SIZE: usize = 256;
const ILLEGAL_FUNCTION: u8 = 1;
const ILLEGAL_ADDRESS: u8 = 2;
const ILLEGAL_VALUE: u8 = 3;

pub struct Device {
    coils: [bool; SIZE],
    holding: [u16; SIZE],
}

impl Device {
    pub fn new() -> Self {
        let mut holding = std::array::from_fn(|i| 1000 + i as u16);
        // 230.0f32 in each supported order, "ABCD", and 50 Hz at 0.01 Hz per count.
        holding[100..=110].copy_from_slice(&[
            0x4366, 0, 0x6643, 0, 0, 0x4366, 0, 0x6643, 0x4142, 0x4344, 5000,
        ]);
        Self {
            coils: [false; SIZE],
            holding,
        }
    }

    fn reply(&mut self, pdu: &[u8]) -> Vec<u8> {
        let fc = pdu[0];
        self.execute(fc, &pdu[1..])
            .unwrap_or_else(|code| vec![fc | 0x80, code])
    }

    fn execute(&mut self, fc: u8, data: &[u8]) -> Result<Vec<u8>, u8> {
        let mut response = vec![fc];
        if fc == 0x41 {
            response.extend(data);
            return Ok(response);
        }
        if !matches!(fc, 1..=6 | 15 | 16) {
            return Err(ILLEGAL_FUNCTION);
        }
        let [hi, lo, a, b, extra @ ..] = data else {
            return Err(ILLEGAL_VALUE);
        };
        if fc <= 6 && !extra.is_empty() {
            return Err(ILLEGAL_VALUE);
        }
        let address = usize::from(u16::from_be_bytes([*hi, *lo]));
        let value = u16::from_be_bytes([*a, *b]);
        let n = if matches!(fc, 5 | 6) {
            1
        } else {
            usize::from(value)
        };
        let max = match fc {
            1 | 2 => 2000,
            3 | 4 => 125,
            15 => 1968,
            16 => 123,
            _ => 1,
        };
        if !(1..=max).contains(&n) {
            return Err(ILLEGAL_VALUE);
        }
        if address + n > SIZE {
            return Err(ILLEGAL_ADDRESS);
        }
        let range = address..address + n;
        match fc {
            1 | 2 => {
                let count = n.div_ceil(8);
                response.push(count as u8);
                response.resize(2 + count, 0);
                for (i, offset) in range.enumerate() {
                    let bit = if fc == 1 {
                        self.coils[offset]
                    } else {
                        offset.is_multiple_of(2)
                    };
                    if bit {
                        response[2 + i / 8] |= 1 << (i % 8);
                    }
                }
            }
            3 | 4 => {
                response.push((2 * n) as u8);
                for offset in range {
                    let register = if fc == 3 {
                        self.holding[offset]
                    } else {
                        2000 + offset as u16
                    };
                    response.extend(register.to_be_bytes());
                }
            }
            5 => {
                self.coils[address] = match value {
                    0 => false,
                    0xff00 => true,
                    _ => return Err(ILLEGAL_VALUE),
                }
            }
            6 => self.holding[address] = value,
            15 | 16 => {
                let count = if fc == 15 { n.div_ceil(8) } else { 2 * n };
                if extra.len() != count + 1 || extra[0] as usize != count {
                    return Err(ILLEGAL_VALUE);
                }
                let payload = &extra[1..];
                for (i, offset) in range.enumerate() {
                    if fc == 15 {
                        self.coils[offset] = payload[i / 8] & (1 << (i % 8)) != 0;
                    } else {
                        self.holding[offset] =
                            u16::from_be_bytes([payload[2 * i], payload[2 * i + 1]]);
                    }
                }
            }
            _ => unreachable!(),
        }
        if fc >= 5 {
            response.extend(&data[..4]);
        }
        Ok(response)
    }

    /// Handle a single TCP client, preserving device state across reconnects.
    pub fn tcp(&mut self, stream: &mut (impl Read + Write)) -> io::Result<()> {
        loop {
            let mut header = [0; 7];
            if stream.read(&mut header[..1])? == 0 {
                return Ok(());
            }
            stream.read_exact(&mut header[1..])?;
            let length = usize::from(u16::from_be_bytes([header[4], header[5]]));
            if header[2..4] != [0, 0] || !(2..=254).contains(&length) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid MBAP header",
                ));
            }
            let mut request = vec![0; length - 1];
            stream.read_exact(&mut request)?;
            let response = if header[6] == 1 {
                self.reply(&request)
            } else {
                vec![request[0] | 0x80, 11]
            };
            header[4..6].copy_from_slice(&((response.len() + 1) as u16).to_be_bytes());
            let mut frame = header.to_vec();
            frame.extend(response);
            stream.write_all(&frame)?;
        }
    }
}

#[cfg(unix)]
pub mod rtu {
    use super::*;
    use crc::{CRC_16_MODBUS, Crc};
    use serialport::{SerialPort, TTYPort};
    use std::time::Duration;

    const CRC: Crc<u16> = Crc::<u16>::new(&CRC_16_MODBUS);

    pub struct Bus {
        master: TTYPort,
        // Keep the raw slave open so the master never sees EIO between clients.
        slave: TTYPort,
    }

    impl Bus {
        pub fn new() -> io::Result<Self> {
            let (mut master, slave) = TTYPort::pair()?;
            master.set_timeout(Duration::from_millis(10))?;
            Ok(Self { master, slave })
        }

        pub fn path(&self) -> String {
            self.slave.name().expect("PTY has a slave path")
        }

        /// Process at most one frame delimited by a quiet interval on the PTY.
        pub fn step(&mut self, device: &mut Device) -> io::Result<()> {
            let mut frame = Vec::new();
            let mut buf = [0; 257];
            loop {
                match self.master.read(&mut buf) {
                    Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                    Ok(n) => {
                        if frame.len() <= 256 {
                            frame.extend(&buf[..n]);
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::TimedOut => break,
                    Err(e) => return Err(e),
                }
            }
            if !(4..=256).contains(&frame.len()) || frame[0] != 1 {
                return Ok(());
            }
            let end = frame.len() - 2;
            if CRC.checksum(&frame[..end]).to_le_bytes() != frame[end..] {
                return Ok(());
            }
            let mut response = vec![1];
            response.extend(device.reply(&frame[1..end]));
            response.extend(CRC.checksum(&response).to_le_bytes());
            self.master.write_all(&response)
        }
    }
}
