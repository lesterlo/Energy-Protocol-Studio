use crate::{
    bridge::ffi,
    value::{Cursor, Value},
};
use std::fmt;
use std::io;

const MAX_INSTANCE: u32 = 0x3f_ffff;

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Read {
        invoke: u8,
        max_apdu: u16,
        property: Property,
    },
    ReadMultiple {
        invoke: u8,
        max_apdu: u16,
        properties: Vec<Property>,
    },
    Ack {
        invoke: u8,
        property: Property,
        values: Vec<Value>,
    },
    AckMultiple {
        invoke: u8,
        readings: Vec<Reading>,
    },
    Error {
        invoke: u8,
        service: u8,
        error: Error,
    },
    Reject {
        invoke: u8,
        reason: u8,
    },
    Abort {
        invoke: u8,
        reason: u8,
    },
    Unsupported {
        invoke: u8,
        service: u8,
    },
    Segmented {
        invoke: u8,
        service: u8,
    },
    WhoIs {
        low: Option<u32>,
        high: Option<u32>,
    },
    IAm {
        instance: u32,
        max_apdu: u16,
        segmentation: u8,
        vendor_id: u16,
    },
}

pub(crate) fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid BACnet APDU")
}

impl Message {
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match *self {
            Self::Read {
                invoke,
                max_apdu,
                property,
            } => {
                out = property.encode(invoke, false, false, true)?;
                out[1] = apdu_code(max_apdu)?;
            }
            Self::ReadMultiple {
                invoke,
                max_apdu,
                ref properties,
            } => {
                out.extend([0, apdu_code(max_apdu)?, invoke, 14]);
                multiple(&mut out, properties.iter().map(|p| (p, None)))?;
            }
            Self::Ack {
                invoke,
                property,
                ref values,
            } => {
                out = property.encode(invoke, true, false, true)?;
                encode_values(&mut out, values)?;
                out.push(0x3f);
            }
            Self::AckMultiple {
                invoke,
                ref readings,
            } => {
                out.extend([0x30, invoke, 14]);
                multiple(
                    &mut out,
                    readings.iter().map(|r| (&r.property, Some(&r.result))),
                )?;
            }
            Self::Error {
                invoke,
                service,
                error,
            } => {
                out.extend([0x50, invoke, service]);
                error.encode(&mut out)?;
            }
            Self::Reject { invoke, reason } => out.extend([0x60, invoke, reason]),
            Self::Abort { invoke, reason } => out.extend([0x71, invoke, reason]),
            Self::Unsupported { .. } | Self::Segmented { .. } => return Err(invalid()),
            Self::WhoIs { low, high } => {
                if low.is_some() != high.is_some() || low > high || high > Some(MAX_INSTANCE) {
                    return Err(invalid());
                }
                return Ok(ffi::encode_discovery(&ffi::Discovery {
                    low: low.map_or(-1, |v| v as i32),
                    high: high.map_or(-1, |v| v as i32),
                    ..Default::default()
                }));
            }
            Self::IAm {
                instance,
                max_apdu,
                segmentation,
                vendor_id,
            } => {
                if instance >= MAX_INSTANCE || max_apdu < 50 || segmentation > 3 {
                    return Err(invalid());
                }
                return Ok(ffi::encode_discovery(&ffi::Discovery {
                    iam: true,
                    instance,
                    max_apdu,
                    segmentation,
                    vendor_id,
                    ..Default::default()
                }));
            }
        }
        if out.len() > 1476 {
            return Err(too_long());
        }
        Ok(out)
    }

    fn decode_discovery(apdu: &[u8]) -> io::Result<Self> {
        let d = ffi::decode_discovery(apdu).map_err(|_| invalid())?;
        if d.iam {
            Ok(Self::IAm {
                instance: d.instance,
                max_apdu: d.max_apdu,
                segmentation: d.segmentation,
                vendor_id: d.vendor_id,
            })
        } else {
            Ok(Self::WhoIs {
                low: d.low.try_into().ok(),
                high: d.high.try_into().ok(),
            })
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Property {
    pub object_type: u16,
    pub instance: u32,
    pub property_id: u32,
    pub array_index: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub property: Property,
    pub result: Result<Vec<Value>, Error>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error {
    pub class: u16,
    pub code: u16,
}

impl std::error::Error for Error {}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self.code {
            31 => "Unknown object",
            32 => "Unknown property",
            42 => "Invalid array index",
            27 => "Read access denied",
            50 => "Property is not an array",
            _ => "BACnet error",
        };
        write!(f, "{text} (class {}, code {})", self.class, self.code)
    }
}

const APDU_SIZES: [u16; 6] = [50, 128, 206, 480, 1024, 1476];
fn apdu_code(n: u16) -> io::Result<u8> {
    APDU_SIZES
        .iter()
        .rposition(|size| *size <= n)
        .map(|i| i as u8)
        .ok_or_else(invalid)
}

pub(crate) fn too_long() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "BACnet APDU exceeds unsegmented size limit",
    )
}

impl Property {
    fn check(self) -> io::Result<Self> {
        if self.object_type > 1023
            || self.instance > MAX_INSTANCE
            || self.property_id > 0xff_ffff
            || self.array_index == Some(u32::MAX)
        {
            return Err(invalid());
        }
        Ok(self)
    }

    fn encode(self, invoke: u8, ack: bool, multiple: bool, begin: bool) -> io::Result<Vec<u8>> {
        self.check()?;
        Ok(ffi::encode_reference(&ffi::Reference {
            object_type: self.object_type,
            instance: self.instance,
            property_id: self.property_id,
            array_index: self.array_index.unwrap_or(u32::MAX),
            invoke,
            ack,
            multiple,
            begin,
        }))
    }

    fn decode(c: &mut Cursor<'_>, id: u32, tag: u8) -> io::Result<Self> {
        let property_id = c.number(tag)?;
        let array_index = if c
            .0
            .first()
            .is_some_and(|b| b & 0xf8 == tag + 16 && b & 7 < 6)
        {
            Some(c.number(tag + 16)?)
        } else {
            None
        };
        Self {
            object_type: (id >> 22) as u16,
            instance: id & MAX_INSTANCE,
            property_id,
            array_index,
        }
        .check()
    }
}

impl Error {
    fn encode(self, out: &mut Vec<u8>) -> io::Result<()> {
        Value::Enumerated(self.class.into()).encode(out)?;
        Value::Enumerated(self.code.into()).encode(out)
    }
    fn decode(c: &mut Cursor<'_>) -> io::Result<Self> {
        Ok(Self {
            class: c.number(0x90)?.try_into().map_err(|_| invalid())?,
            code: c.number(0x90)?.try_into().map_err(|_| invalid())?,
        })
    }
}

fn encode_values(out: &mut Vec<u8>, values: &[Value]) -> io::Result<()> {
    for v in values {
        v.encode(out)?;
        if out.len() > 1476 {
            return Err(too_long());
        }
    }
    Ok(())
}

fn multiple<'a>(
    out: &mut Vec<u8>,
    items: impl Iterator<Item = (&'a Property, Option<&'a Result<Vec<Value>, Error>>)>,
) -> io::Result<()> {
    let mut previous = None;
    for (p, result) in items {
        let object = Some((p.object_type, p.instance));
        let begin = previous != object;
        if begin && previous.is_some() {
            out.push(0x1f);
        }
        out.extend(p.encode(0, result.is_some(), true, begin)?);
        previous = object;
        match result {
            Some(Ok(values)) => {
                out.push(0x4e);
                encode_values(out, values)?;
                out.push(0x4f);
            }
            Some(Err(error)) => {
                out.push(0x5e);
                error.encode(out)?;
                out.push(0x5f);
            }
            None => (),
        }
        if out.len() > 1476 {
            return Err(too_long());
        }
    }
    if previous.is_none() {
        return Err(invalid());
    }
    out.push(0x1f);
    Ok(())
}

fn object(c: &mut Cursor<'_>) -> io::Result<u32> {
    c.tag(0x0c)?;
    Ok(u32::from_be_bytes(c.take(4)?.try_into().unwrap()))
}

impl Message {
    pub fn decode(apdu: &[u8]) -> io::Result<Self> {
        if apdu.len() > 1476 {
            return Err(too_long());
        }
        let mut c = Cursor(apdu);
        let pdu = c.byte()?;
        if pdu == 0x10 {
            return Self::decode_discovery(apdu);
        }
        let ack = pdu == 0x30;
        let max_apdu = if matches!(pdu, 0 | 2) {
            *APDU_SIZES
                .get((c.byte()? & 15) as usize)
                .ok_or_else(invalid)?
        } else {
            0
        };
        let invoke = c.byte()?;
        let service = c.byte()?;
        let message = match pdu {
            0x50 => Self::Error {
                invoke,
                service,
                error: Error::decode(&mut c)?,
            },
            0x60 => Self::Reject {
                invoke,
                reason: service,
            },
            0x71 => Self::Abort {
                invoke,
                reason: service,
            },
            0x38 | 0x3c => {
                c.byte()?;
                return Ok(Self::Segmented {
                    invoke,
                    service: c.byte()?,
                });
            }
            0 | 2 | 0x30 if service == 12 => {
                let id = object(&mut c)?;
                let property = Property::decode(&mut c, id, 0x18)?;
                if ack {
                    Self::Ack {
                        invoke,
                        property,
                        values: c.values(0x38)?,
                    }
                } else {
                    Self::Read {
                        invoke,
                        max_apdu,
                        property,
                    }
                }
            }
            0 | 2 | 0x30 if service == 14 => {
                let mut readings = Vec::new();
                let mut properties = Vec::new();
                loop {
                    let id = object(&mut c)?;
                    c.tag(0x1e)?;
                    loop {
                        let property = Property::decode(&mut c, id, if ack { 0x28 } else { 8 })?;
                        if ack {
                            let result = if c.0.first() == Some(&0x5e) {
                                c.byte()?;
                                let e = Error::decode(&mut c)?;
                                c.tag(0x5f)?;
                                Err(e)
                            } else {
                                Ok(c.values(0x48)?)
                            };
                            readings.push(Reading { property, result });
                        } else {
                            properties.push(property);
                        }
                        if c.0.first() == Some(&0x1f) {
                            c.byte()?;
                            break;
                        }
                    }
                    if c.0.is_empty() {
                        break;
                    }
                }
                if ack {
                    Self::AckMultiple { invoke, readings }
                } else {
                    Self::ReadMultiple {
                        invoke,
                        max_apdu,
                        properties,
                    }
                }
            }
            0 | 2 => return Ok(Self::Unsupported { invoke, service }),
            _ => return Err(invalid()),
        };
        if !c.0.is_empty() {
            return Err(invalid());
        }
        Ok(message)
    }
}
