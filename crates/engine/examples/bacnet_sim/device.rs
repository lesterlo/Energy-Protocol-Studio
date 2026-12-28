use bacnet::{Error, Link, Message, Property, Reading, Value};
use std::{
    io,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const OBJECTS: [(u16, u32, &str); 8] = [
    (8, 1001, "Energy Meter Simulator"),
    (0, 1, "Voltage"),
    (0, 2, "Current"),
    (0, 3, "Active Power"),
    (0, 4, "Frequency"),
    (3, 1, "Breaker Status"),
    (13, 1, "Operating Mode"),
    (2, 1, "Energy Consumption"),
];

fn array(values: Vec<Value>, index: Option<u32>) -> Result<Vec<Value>, Error> {
    match index {
        None => Ok(values),
        Some(0) => Ok(vec![Value::Unsigned(values.len() as u32)]),
        Some(i) => values
            .get((i - 1) as usize)
            .map(|v| vec![v.clone()])
            .ok_or(Error { class: 2, code: 42 }),
    }
}

fn read(p: Property, tick: u32, max_apdu: u16) -> Result<Vec<Value>, Error> {
    use Value::*;
    let (t, i) = (p.object_type, p.instance);
    let n = OBJECTS
        .iter()
        .position(|&(kind, id, _)| (t, i) == (kind, id))
        .ok_or(Error { class: 1, code: 31 })?;
    match (t, p.property_id) {
        (8, 76) => {
            return array(
                OBJECTS
                    .iter()
                    .map(|&(kind, id, _)| ObjectId(kind, id))
                    .collect(),
                p.array_index,
            );
        }
        (13, 110) => {
            return array(
                ["Stopped", "Running", "Fault"]
                    .map(|s| String(s.into()))
                    .into(),
                p.array_index,
            );
        }
        _ if p.array_index.is_some() => return Err(Error { class: 2, code: 50 }),
        _ => (),
    }
    let delta = (tick % 10) as f32;
    Ok(vec![match (t, p.property_id) {
        (_, 75) => ObjectId(t, i),
        (_, 77) => String(OBJECTS[n].2.into()),
        (_, 79) => Enumerated(t.into()),
        (_, 28) => String(format!("Simulated {}", OBJECTS[n].2)),
        (8, 120) => Unsigned(999),
        (8, 121) => String("Energy Protocol Tester".into()),
        (8, 70) => String("Virtual meter".into()),
        (8, 62) => Unsigned(max_apdu.into()),
        (8, 107) => Enumerated(3),
        (8, 112) => Enumerated(0),
        (0 | 2, 117) => Enumerated([0, 5, 3, 48, 27, 0, 0, 19][n]),
        (3, 4) => String("Active".into()),
        (3, 46) => String("Inactive".into()),
        (13, 74) => Unsigned(3),
        (0 | 2 | 3 | 13, 85) => match n {
            1 => Real((2305. + delta) / 10.),
            2 => Real((124. + delta) / 10.),
            3 => Real((285. + delta) / 100.),
            4 => Real((5000. + delta) / 100.),
            5 => Enumerated(u32::from((tick / 5).is_multiple_of(2))),
            6 => Unsigned(if (tick / 5).is_multiple_of(2) { 2 } else { 1 }),
            _ => Real((123456. + tick as f32) / 10.),
        },
        (0 | 2 | 3 | 13, 111) => Bits(vec![false; 4]),
        (0 | 2 | 3 | 13, 81) => Boolean(false),
        (0 | 2 | 3 | 13, 36 | 103) => Enumerated(0),
        _ => return Err(Error { class: 2, code: 32 }),
    }])
}

fn reply(request: Message, fault: &str, tick: u32, max_apdu: u16) -> Option<Message> {
    use Message::*;
    if fault == "timeout" && !matches!(request, WhoIs { .. }) {
        return None;
    }
    Some(match request {
        WhoIs { low, high } if low.unwrap_or(0) <= 1001 && high.unwrap_or(u32::MAX) >= 1001 => {
            IAm {
                instance: 1001,
                max_apdu,
                segmentation: 3,
                vendor_id: 999,
            }
        }
        Read {
            invoke, property, ..
        } => match read(property, tick, max_apdu) {
            Ok(values) => Ack {
                invoke,
                property,
                values,
            },
            Err(error) => Error {
                invoke,
                service: 12,
                error,
            },
        },
        ReadMultiple { invoke, .. } if fault == "no-rpm" => Reject { invoke, reason: 9 },
        ReadMultiple {
            invoke, properties, ..
        } => AckMultiple {
            invoke,
            readings: properties
                .into_iter()
                .map(|property| Reading {
                    property,
                    result: read(property, tick, max_apdu),
                })
                .collect(),
        },
        Unsupported { invoke, .. } => Reject { invoke, reason: 9 },
        _ => return None,
    })
}

pub fn serve(link: Link, fault: &str, stop: &AtomicBool) -> io::Result<()> {
    serve_meter(link, fault, stop, None)
}

pub fn serve_meter(
    mut link: Link,
    fault: &str,
    stop: &AtomicBool,
    virtual_peer: Option<&dyn serialport::SerialPort>,
) -> io::Result<()> {
    let start = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        // With no client attached, Poll For Master frames would eventually
        // fill the PTY. Pause the virtual bus until the peer drains its queue.
        if let Some(peer) = virtual_peer
            && peer.bytes_to_read()? >= 32
        {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        let Some((address, request)) = link.recv(Duration::from_millis(20))? else {
            continue;
        };
        let limit = match &request {
            Message::Read { max_apdu, .. } | Message::ReadMultiple { max_apdu, .. } => {
                link.max_apdu().min(*max_apdu)
            }
            _ => link.max_apdu(),
        };
        let tick = start.elapsed().as_secs() as u32;
        if let Some(mut response) = reply(request, fault, tick, link.max_apdu()) {
            if let Message::Ack { invoke, .. } | Message::AckMultiple { invoke, .. } = response
                && !response
                    .encode()
                    .is_ok_and(|buf| buf.len() <= usize::from(limit))
            {
                response = Message::Abort { invoke, reason: 4 };
            }
            link.send(address, &response)?;
        }
    }
    Ok(())
}
