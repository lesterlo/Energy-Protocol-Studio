use crc::{CRC_16_MODBUS, Crc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    Read {
        fc: u8,
        address: u16,
        quantity: u16,
    },
    Write {
        fc: u8,
        address: u16,
        values: Vec<u16>,
    },
    /// Data excludes the function code. Expected length includes RTU unit and CRC.
    Raw {
        fc: u8,
        data: Vec<u8>,
        expected_len: Option<usize>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Values(Vec<u16>),
    Written,
    Raw(Vec<u8>),
}

fn check_range(address: u16, count: usize, max: usize) -> Result<(), String> {
    if !(1..=max).contains(&count) {
        return Err(format!("Quantity must be 1–{max}"));
    }
    if address as usize + count > 65536 {
        return Err("Last address exceeds 65535".into());
    }
    Ok(())
}

impl Request {
    pub fn function(&self) -> u8 {
        match self {
            Self::Read { fc, .. } | Self::Write { fc, .. } | Self::Raw { fc, .. } => *fc,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Read {
                fc,
                address,
                quantity,
            } => {
                let max = match fc {
                    1 | 2 => 2000,
                    3 | 4 => 125,
                    _ => return Err("Expected read function 1–4".into()),
                };
                check_range(*address, *quantity as usize, max)
            }
            Self::Write {
                fc,
                address,
                values,
            } => {
                let max = match fc {
                    5 | 6 => 1,
                    15 => 1968,
                    16 => 123,
                    _ => return Err("Expected write function 5, 6, 15 or 16".into()),
                };
                check_range(*address, values.len(), max)?;
                if matches!(fc, 5 | 15) && values.iter().any(|&v| v > 1) {
                    return Err("Coils must be 0 or 1".into());
                }
                Ok(())
            }
            Self::Raw {
                fc,
                data,
                expected_len,
            } => {
                if !(1..=127).contains(fc) || data.len() > 252 {
                    return Err("Raw requests require function 1–127 and 0–252 data bytes".into());
                }
                if expected_len.is_some_and(|n| !(4..=256).contains(&n)) {
                    return Err("Expected RTU frame length must be 4–256 bytes".into());
                }
                Ok(())
            }
        }
    }

    pub fn pdu(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        let mut pdu = Vec::new();
        match self {
            Self::Raw { fc, data, .. } => {
                pdu.push(*fc);
                pdu.extend(data);
            }
            Self::Read {
                fc,
                address,
                quantity,
            } => {
                pdu.push(*fc);
                pdu.extend(address.to_be_bytes());
                pdu.extend(quantity.to_be_bytes());
            }
            Self::Write {
                fc,
                address,
                values,
            } => {
                pdu.push(*fc);
                pdu.extend(address.to_be_bytes());
                if *fc == 5 {
                    pdu.extend([if values[0] == 1 { 0xff } else { 0 }, 0]);
                } else if *fc == 6 {
                    pdu.extend(values[0].to_be_bytes());
                } else {
                    pdu.extend((values.len() as u16).to_be_bytes());
                    if *fc == 15 {
                        pdu.push(values.len().div_ceil(8) as u8);
                        for bits in values.chunks(8) {
                            pdu.push(
                                bits.iter()
                                    .enumerate()
                                    .fold(0, |acc, (i, &v)| acc | ((v as u8) << i)),
                            );
                        }
                    } else {
                        pdu.push((values.len() * 2) as u8);
                        for v in values {
                            pdu.extend(v.to_be_bytes());
                        }
                    }
                }
            }
        }
        Ok(pdu)
    }

    /// Decode a validated request's reply, without interpreting raw data as a typed reply.
    pub fn decode(&self, pdu: &[u8]) -> Result<Reply, String> {
        self.validate()?;
        let Some((&fc, data)) = pdu.split_first() else {
            return Err("Missing function code".into());
        };
        if fc == (self.function() | 0x80) {
            let [code] = data else {
                return Err("Invalid exception length".into());
            };
            let reason = match code {
                1 => "illegal function",
                2 => "illegal data address",
                3 => "illegal data value",
                4 => "server device failure",
                5 => "acknowledge",
                6 => "server busy",
                8 => "memory parity error",
                10 => "gateway path unavailable",
                11 => "gateway target failed to respond",
                _ => "unknown exception",
            };
            return Err(format!("Modbus exception 0x{code:02X} ({reason})"));
        }
        if fc != self.function() {
            return Err("Response function code mismatch".into());
        }
        if pdu.len() > 253 {
            return Err("Oversized response PDU".into());
        }
        match self {
            Self::Read { quantity, .. } => {
                let count = *quantity as usize;
                let size = if fc <= 2 {
                    count.div_ceil(8)
                } else {
                    count * 2
                };
                if data.len() != size + 1 || data[0] as usize != size {
                    return Err("Read response byte count mismatch".into());
                }
                let bytes = &data[1..];
                let values = if fc <= 2 {
                    (0..count)
                        .map(|i| u16::from((bytes[i / 8] >> (i % 8)) & 1))
                        .collect()
                } else {
                    bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .copied()
                        .map(u16::from_be_bytes)
                        .collect()
                };
                Ok(Reply::Values(values))
            }
            Self::Write { .. } if pdu == &self.pdu()?[..5] => Ok(Reply::Written),
            Self::Write { .. } => {
                Err("Write response did not echo address and value or quantity".into())
            }
            Self::Raw { .. } => Ok(Reply::Raw(data.to_vec())),
        }
    }

    /// Construct the exact wire request. A transaction ID selects Modbus TCP.
    pub fn frame(&self, unit: u8, transaction: Option<u16>) -> Result<Vec<u8>, String> {
        let pdu = self.pdu()?;
        let mut bytes = Vec::new();
        if let Some(id) = transaction {
            bytes.extend(id.to_be_bytes());
            bytes.extend([0, 0]);
            bytes.extend(((pdu.len() + 1) as u16).to_be_bytes());
        }
        bytes.push(unit);
        bytes.extend(pdu);
        if transaction.is_none() {
            bytes.extend(crc(&bytes));
        }
        Ok(bytes)
    }
}

pub(super) fn crc(bytes: &[u8]) -> [u8; 2] {
    Crc::<u16>::new(&CRC_16_MODBUS)
        .checksum(bytes)
        .to_le_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(fc: u8, quantity: u16) -> Request {
        Request::Read {
            fc,
            address: 0,
            quantity,
        }
    }
    fn write(fc: u8, values: &[u16]) -> Request {
        Request::Write {
            fc,
            address: 1,
            values: values.to_vec(),
        }
    }
    fn raw(fc: u8, n: usize) -> Request {
        Request::Raw {
            fc,
            data: vec![0; n],
            expected_len: None,
        }
    }

    #[test]
    fn wire_vectors_and_bit_order() {
        assert_eq!(
            read(3, 10).frame(1, None).unwrap(),
            [1, 3, 0, 0, 0, 10, 0xc5, 0xcd]
        );
        assert_eq!(
            read(3, 10).frame(1, Some(123)).unwrap(),
            [0, 123, 0, 0, 0, 6, 1, 3, 0, 0, 0, 10]
        );
        for fc in [1, 2] {
            assert_eq!(
                read(fc, 9).decode(&[fc, 2, 5, 1]),
                Ok(Reply::Values(vec![1, 0, 1, 0, 0, 0, 0, 0, 1]))
            );
        }
        for fc in [3, 4] {
            assert_eq!(
                read(fc, 2).decode(&[fc, 4, 0x12, 0x34, 0xff, 0xff]),
                Ok(Reply::Values(vec![0x1234, 65535]))
            );
        }
        for (req, pdu) in [
            (write(5, &[1]), vec![5, 0, 1, 255, 0]),
            (write(6, &[123]), vec![6, 0, 1, 0, 123]),
            (
                write(15, &[1, 0, 1, 0, 0, 0, 0, 0, 1]),
                vec![15, 0, 1, 0, 9, 2, 5, 1],
            ),
            (write(16, &[1, 256]), vec![16, 0, 1, 0, 2, 4, 0, 1, 1, 0]),
        ] {
            assert_eq!(req.pdu().unwrap(), pdu);
            assert_eq!(req.decode(&pdu[..5]), Ok(Reply::Written));
            assert!(req.decode(&[pdu[0], 0, 2, 0, 1]).is_err());
        }
    }

    #[test]
    fn opaque_data_and_exceptions() {
        for fc in [1, 3, 16, 65, 127] {
            assert_eq!(raw(fc, 0).decode(&[fc, 5, 2]), Ok(Reply::Raw(vec![5, 2])));
            assert!(
                raw(fc, 252)
                    .decode(&[fc | 0x80, 2])
                    .unwrap_err()
                    .contains("illegal data address")
            );
        }
        for pdu in [&[][..], &[3], &[3, 1, 0, 0], &[4, 2, 0, 0], &[0x83, 2, 3]] {
            assert!(read(3, 1).decode(pdu).is_err());
        }
    }

    #[test]
    fn bounds() {
        for r in [
            read(1, 2000),
            read(4, 125),
            write(15, &[0; 1968]),
            write(16, &[0; 123]),
            raw(127, 252),
        ] {
            assert!(r.pdu().unwrap().len() <= 253);
        }
        for r in [
            read(1, 2001),
            read(4, 126),
            read(1, 0),
            write(6, &[]),
            write(5, &[2]),
            write(15, &[0; 1969]),
            write(16, &[0; 124]),
            raw(0, 0),
            raw(128, 0),
            raw(1, 253),
            Request::Read {
                fc: 3,
                address: 65535,
                quantity: 2,
            },
        ] {
            assert!(r.pdu().is_err());
        }
    }
}
