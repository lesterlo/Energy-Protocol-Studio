use crate::codec::invalid;
use std::{fmt, io};

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Boolean(bool),
    Unsigned(u32),
    Signed(i32),
    Real(f32),
    Double(f64),
    Octets(Vec<u8>),
    String(String),
    Bits(Vec<bool>),
    Enumerated(u32),
    Date([u8; 4]),
    Time([u8; 4]),
    ObjectId(u16, u32),
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => f.write_str("Null"),
            Self::Boolean(v) => v.fmt(f),
            Self::Unsigned(v) | Self::Enumerated(v) => v.fmt(f),
            Self::Signed(v) => v.fmt(f),
            Self::Real(v) => v.fmt(f),
            Self::Double(v) => v.fmt(f),
            Self::String(v) => f.write_str(v),
            Self::Octets(v) => write!(f, "{v:02X?}"),
            Self::Bits(v) => v
                .iter()
                .try_for_each(|b| f.write_str(if *b { "1" } else { "0" })),
            Self::Date([year, month, day, _]) => {
                write!(f, "{}-{month:02}-{day:02}", 1900 + u16::from(*year))
            }
            Self::Time([h, m, s, hs]) => write!(f, "{h:02}:{m:02}:{s:02}.{hs:02}"),
            Self::ObjectId(t, i) => write!(f, "{t}:{i}"),
        }
    }
}

// Only flat application values are accepted. A context closing tag terminates
// a property value list and must be consumed by the enclosing service decoder.
pub(crate) struct Cursor<'a>(pub &'a [u8]);

impl<'a> Cursor<'a> {
    pub fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n).ok_or_else(invalid)?;
        self.0 = tail;
        Ok(head)
    }
    pub fn byte(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn tag(&mut self, expected: u8) -> io::Result<()> {
        if self.byte()? == expected {
            Ok(())
        } else {
            Err(invalid())
        }
    }
    pub fn data(&mut self, tag: u8) -> io::Result<&'a [u8]> {
        let head = self.byte()?;
        if head & 0xf8 != tag {
            return Err(invalid());
        }
        let len = match head & 7 {
            0..=4 => usize::from(head & 7),
            5 => match self.byte()? {
                254 => u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize,
                255 => u32::from_be_bytes(self.take(4)?.try_into().unwrap()) as usize,
                n => usize::from(n),
            },
            _ => return Err(invalid()),
        };
        self.take(len)
    }
    pub fn number(&mut self, tag: u8) -> io::Result<u32> {
        integer(self.data(tag)?, 0)
    }
    pub fn values(&mut self, tag: u8) -> io::Result<Vec<Value>> {
        self.tag(tag | 6)?;
        let mut values = Vec::new();
        while self.0.first() != Some(&(tag | 7)) {
            let head = *self.0.first().ok_or_else(invalid)?;
            if head == 0x10 || head == 0x11 {
                values.push(Value::Boolean(self.byte()? == 0x11));
                continue;
            }
            let tag = head & 0xf0;
            let bytes = self.data(tag)?;
            values.push(match tag {
                0 if bytes.is_empty() => Value::Null,
                0x20 => Value::Unsigned(integer(bytes, 0)?),
                0x30 => Value::Signed(integer(
                    bytes,
                    if bytes.first() >= Some(&128) {
                        u32::MAX
                    } else {
                        0
                    },
                )? as i32),
                0x40 => Value::Real(f32::from_be_bytes(bytes.try_into().map_err(|_| invalid())?)),
                0x50 => Value::Double(f64::from_be_bytes(bytes.try_into().map_err(|_| invalid())?)),
                0x60 => Value::Octets(bytes.to_vec()),
                0x70 => Value::String(match bytes {
                    [0, s @ ..] => std::str::from_utf8(s).map_err(|_| invalid())?.to_owned(),
                    [4, s @ ..] if s.len().is_multiple_of(2) => char::decode_utf16(
                        s.as_chunks::<2>().0.iter().copied().map(u16::from_be_bytes),
                    )
                    .collect::<Result<_, _>>()
                    .map_err(|_| invalid())?,
                    [5, s @ ..] => s.iter().copied().map(char::from).collect(),
                    _ => return Err(invalid()),
                }),
                0x80 => {
                    let (&unused, data) = bytes.split_first().ok_or_else(invalid)?;
                    if unused > 7 || (data.is_empty() && unused != 0) {
                        return Err(invalid());
                    }
                    Value::Bits(
                        (0..data.len() * 8 - unused as usize)
                            .map(|i| data[i / 8] & (128 >> (i % 8)) != 0)
                            .collect(),
                    )
                }
                0x90 => Value::Enumerated(integer(bytes, 0)?),
                0xa0 => Value::Date(bytes.try_into().map_err(|_| invalid())?),
                0xb0 => Value::Time(bytes.try_into().map_err(|_| invalid())?),
                0xc0 => {
                    let id = u32::from_be_bytes(bytes.try_into().map_err(|_| invalid())?);
                    Value::ObjectId((id >> 22) as u16, id & 0x3f_ffff)
                }
                _ => return Err(invalid()),
            });
        }
        self.byte()?;
        Ok(values)
    }
}

fn integer(bytes: &[u8], initial: u32) -> io::Result<u32> {
    if !(1..=4).contains(&bytes.len()) {
        return Err(invalid());
    }
    Ok(bytes.iter().fold(initial, |v, b| (v << 8) | u32::from(*b)))
}

fn header(out: &mut Vec<u8>, tag: u8, n: usize) -> io::Result<()> {
    match n {
        0..=4 => out.push(tag | n as u8),
        5..=253 => out.extend([tag | 5, n as u8]),
        254..=1476 => {
            out.extend([tag | 5, 254]);
            out.extend((n as u16).to_be_bytes());
        }
        _ => return Err(invalid()),
    }
    Ok(())
}

impl Value {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Null => out.push(0),
            Self::Boolean(b) => out.push(0x10 | u8::from(*b)),
            Self::Unsigned(n) | Self::Enumerated(n) => {
                let size = ((32 - n.leading_zeros()).div_ceil(8) as usize).max(1);
                header(
                    out,
                    if matches!(self, Self::Unsigned(_)) {
                        0x20
                    } else {
                        0x90
                    },
                    size,
                )?;
                out.extend(&n.to_be_bytes()[4 - size..]);
            }
            Self::Signed(n) => {
                let size = ((33 - n.leading_zeros().max(n.leading_ones())).div_ceil(8)) as usize;
                header(out, 0x30, size)?;
                out.extend(&n.to_be_bytes()[4 - size..]);
            }
            Self::Real(n) => {
                out.push(0x44);
                out.extend(n.to_be_bytes());
            }
            Self::Double(n) => {
                out.extend([0x55, 8]);
                out.extend(n.to_be_bytes());
            }
            Self::Octets(bytes) => {
                header(out, 0x60, bytes.len())?;
                out.extend(bytes);
            }
            Self::String(s) => {
                header(out, 0x70, s.len() + 1)?;
                out.push(0);
                out.extend(s.as_bytes());
            }
            Self::Bits(bits) => {
                let count = bits.len().div_ceil(8);
                header(out, 0x80, count + 1)?;
                out.push((count * 8 - bits.len()) as u8);
                for chunk in bits.chunks(8) {
                    out.push(
                        chunk
                            .iter()
                            .enumerate()
                            .fold(0, |b, (i, v)| b | (u8::from(*v) << (7 - i))),
                    );
                }
            }
            Self::Date(d) => {
                out.push(0xa4);
                out.extend(d);
            }
            Self::Time(t) => {
                out.push(0xb4);
                out.extend(t);
            }
            Self::ObjectId(t, i) => {
                if *t > 1023 || *i > 0x3f_ffff {
                    return Err(invalid());
                }
                out.push(0xc4);
                out.extend(((u32::from(*t) << 22) | *i).to_be_bytes());
            }
        }
        Ok(())
    }
}
