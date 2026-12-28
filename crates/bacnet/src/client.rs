use crate::{Address, Error, Link, Message, Property, Reading, Traffic, Value};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub address: Address,
    pub instance: u32,
    pub max_apdu: u16,
    pub segmentation: u8,
    pub vendor_id: u16,
}

/// A synchronous session holds at most one outstanding confirmed request.
pub struct Client {
    link: Link,
    timeout: Duration,
    retries: u8,
    invoke: u8,
    cancel: Arc<AtomicBool>,
    discovered: Vec<Device>,
}

impl Client {
    pub fn new(link: Link, timeout: Duration, retries: u8) -> Self {
        Self {
            link,
            timeout,
            retries,
            invoke: 0,
            cancel: Arc::default(),
            discovered: Vec::new(),
        }
    }
    pub fn set_cancel_flag(&mut self, flag: Arc<AtomicBool>) {
        self.cancel = flag;
    }
    pub fn take_traffic(&mut self) -> Vec<Traffic> {
        self.link.history.drain(..).collect()
    }
    fn check(&self) -> io::Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(())
    }
    fn receive(
        &mut self,
        start: Instant,
        duration: Duration,
    ) -> io::Result<Option<(Address, Message)>> {
        while let Some(left) = duration.checked_sub(start.elapsed()) {
            self.check()?;
            if let Some(packet) = self.link.recv(left.min(Duration::from_millis(20)))? {
                return Ok(Some(packet));
            }
        }
        self.check()?;
        Ok(None)
    }
    pub fn idle(&mut self, duration: Duration) -> io::Result<()> {
        let start = Instant::now();
        while self.receive(start, duration)?.is_some() {}
        Ok(())
    }
    pub fn discover(
        &mut self,
        target: Address,
        low: Option<u32>,
        high: Option<u32>,
    ) -> io::Result<Vec<Device>> {
        let result = self.discover_inner(target, low, high);
        self.link.cancel_pending();
        result
    }

    fn discover_inner(
        &mut self,
        target: Address,
        low: Option<u32>,
        high: Option<u32>,
    ) -> io::Result<Vec<Device>> {
        self.check()?;
        let (low, high) = match (low, high) {
            (None, None) => (None, None),
            _ => (Some(low.unwrap_or(0)), Some(high.unwrap_or(0x3f_ffff))),
        };
        self.link.send(target, &Message::WhoIs { low, high })?;
        let start = Instant::now();
        let mut devices: Vec<Device> = Vec::new();
        while let Some((address, msg)) = self.receive(start, self.timeout)? {
            if target != Address::Broadcast && target != address {
                continue;
            }
            if let Message::IAm {
                instance,
                max_apdu,
                segmentation,
                vendor_id,
            } = msg
                && low.is_none_or(|l| instance >= l)
                && high.is_none_or(|h| instance <= h)
                && !devices
                    .iter()
                    .any(|d| d.address == address && d.instance == instance)
            {
                devices.push(Device {
                    address,
                    instance,
                    max_apdu,
                    segmentation,
                    vendor_id,
                });
                if devices.len() == 1024 {
                    break;
                }
            }
        }
        self.discovered.clone_from(&devices);
        Ok(devices)
    }

    fn request(
        &mut self,
        target: Address,
        props: &[Property],
        multiple: bool,
    ) -> io::Result<Message> {
        let result = self.request_inner(target, props, multiple);
        self.link.cancel_pending();
        result
    }

    fn request_inner(
        &mut self,
        target: Address,
        props: &[Property],
        multiple: bool,
    ) -> io::Result<Message> {
        if target == Address::Broadcast || props.is_empty() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.invoke = self.invoke.wrapping_add(1);
        let invoke = self.invoke;
        let max_apdu = self.link.max_apdu();
        let (service, request) = if multiple {
            (
                14,
                Message::ReadMultiple {
                    invoke,
                    max_apdu,
                    properties: props.to_vec(),
                },
            )
        } else {
            (
                12,
                Message::Read {
                    invoke,
                    max_apdu,
                    property: props[0],
                },
            )
        };
        if multiple
            && let Some(peer) = self.discovered.iter().find(|d| d.address == target)
            && request.encode()?.len() > usize::from(peer.max_apdu)
        {
            return Err(crate::codec::too_long());
        }
        for _ in 0..=self.retries {
            self.check()?;
            self.link.cancel_pending();
            self.link.send(target, &request)?;
            let start = Instant::now();
            while let Some((address, response)) = self.receive(start, self.timeout)? {
                if address != target {
                    continue;
                }
                match &response {
                    Message::Ack {
                        invoke: i,
                        property,
                        ..
                    } if !multiple && *i == invoke && *property == props[0] => return Ok(response),
                    Message::AckMultiple {
                        invoke: i,
                        readings,
                    } if multiple
                        && *i == invoke
                        && readings
                            .iter()
                            .map(|r| r.property)
                            .eq(props.iter().copied()) =>
                    {
                        return Ok(response);
                    }
                    Message::Error {
                        invoke: i,
                        service: s,
                        error,
                    } if *i == invoke && *s == service => {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, *error));
                    }
                    Message::Reject { invoke: i, reason } if *i == invoke => {
                        let kind = if matches!(reason, 1 | 9) {
                            io::ErrorKind::Unsupported
                        } else {
                            io::ErrorKind::InvalidData
                        };
                        return Err(io::Error::new(kind, format!("BACnet Reject {reason}")));
                    }
                    Message::Abort { invoke: i, reason } if *i == invoke => {
                        let kind = if matches!(reason, 1 | 4 | 11) {
                            io::ErrorKind::Unsupported
                        } else {
                            io::ErrorKind::InvalidData
                        };
                        return Err(io::Error::new(
                            kind,
                            if *reason == 4 {
                                "BACnet Abort 4 (segmentation unsupported)".to_string()
                            } else {
                                format!("BACnet Abort {reason}")
                            },
                        ));
                    }
                    Message::Segmented {
                        invoke: i,
                        service: s,
                    } if *i == invoke && *s == service => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Segmented BACnet responses are unsupported",
                        ));
                    }
                    _ => (),
                }
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("BACnet read timed out waiting for {target}"),
        ))
    }

    pub fn read(&mut self, target: Address, property: Property) -> io::Result<Vec<Value>> {
        let Message::Ack { values, .. } = self.request(target, &[property], false)? else {
            unreachable!()
        };
        Ok(values)
    }
    /// Retry individually only for an unsupported or oversized batch. Keep
    /// individual property errors alongside successful readings.
    pub fn read_multiple(
        &mut self,
        target: Address,
        properties: &[Property],
    ) -> io::Result<Vec<Reading>> {
        match self.request(target, properties, true) {
            Ok(Message::AckMultiple { readings, .. }) => return Ok(readings),
            Ok(_) => unreachable!(),
            Err(e)
                if e.kind() == io::ErrorKind::Unsupported
                    || (e.kind() == io::ErrorKind::InvalidInput
                        && !properties.is_empty()
                        && target != Address::Broadcast)
                    || remote(&e)
                        .is_some_and(|error| matches!(error.code, 45 | 51 | 54 | 59 | 67)) => {}
            Err(e) => return Err(e),
        }
        properties
            .iter()
            .map(|&property| {
                let result = match self.read(target, property) {
                    Ok(values) => Ok(values),
                    Err(e) => Err(remote(&e).ok_or(e)?),
                };
                Ok(Reading { property, result })
            })
            .collect()
    }
}

fn remote(e: &io::Error) -> Option<Error> {
    e.get_ref()?.downcast_ref::<Error>().copied()
}
