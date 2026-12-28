use crate::{
    Message, Property, Traffic, Value,
    link::{bvlc, npdu},
};

impl Traffic {
    /// Decode a recorded datagram or an MS/TP frame accepted by the port FSM.
    pub fn summary(&self) -> String {
        let (packet, broadcast) = match self.bytes.as_slice() {
            [0x55, 0xff, kind, _, _, 0, 0, _] => {
                return match kind {
                    0 => "MS/TP Token",
                    1 => "MS/TP Poll For Master",
                    2 => "MS/TP Reply To Poll For Master",
                    7 => "MS/TP Reply Postponed",
                    _ => "MS/TP control frame",
                }
                .into();
            }
            [0x55, 0xff, 5 | 6, dest, _, hi, lo, _, packet @ .., _, _]
                if packet.len() == usize::from(u16::from_be_bytes([*hi, *lo])) =>
            {
                (packet, *dest == 255)
            }
            frame => match bvlc(frame) {
                Some(packet) => packet,
                None => return "Malformed or unsupported frame".into(),
            },
        };
        let Some(msg) = npdu(packet, broadcast).and_then(|apdu| Message::decode(apdu).ok()) else {
            return "Malformed or unsupported BACnet message".into();
        };
        match msg {
            Message::WhoIs {
                low: Some(l),
                high: Some(h),
            } => format!("Who-Is  {l}–{h}"),
            Message::WhoIs { .. } => "Who-Is".into(),
            Message::IAm {
                instance,
                max_apdu,
                vendor_id,
                ..
            } => format!("I-Am  device {instance}  vendor {vendor_id}  max APDU {max_apdu}"),
            Message::Read {
                invoke, property, ..
            } => format!("ReadProperty  #{invoke}  {}", reference(property)),
            Message::ReadMultiple {
                invoke, properties, ..
            } => format!(
                "ReadPropertyMultiple  #{invoke}  {} properties  {}",
                properties.len(),
                reference(properties[0])
            ),
            Message::Ack {
                invoke,
                property,
                values,
            } => format!(
                "ReadProperty ACK  #{invoke}  {} = {}",
                reference(property),
                first(&values)
            ),
            Message::AckMultiple { invoke, readings } => {
                let r = &readings[0];
                let value = match &r.result {
                    Ok(values) => first(values),
                    Err(e) => e.to_string(),
                };
                format!(
                    "ReadPropertyMultiple ACK  #{invoke}  {} properties  {} = {value}",
                    readings.len(),
                    reference(r.property)
                )
            }
            Message::Reject { invoke, reason } => format!("Reject  #{invoke}  reason {reason}"),
            Message::Abort { invoke, reason } => format!("Abort  #{invoke}  reason {reason}"),
            Message::Error {
                invoke,
                service,
                error,
            } => format!("Error  #{invoke}  service {service}  {error}"),
            Message::Unsupported { invoke, service } => {
                format!("Unsupported request  #{invoke}  service {service}")
            }
            Message::Segmented { invoke, service } => {
                format!("Segmented ACK  #{invoke}  service {service}")
            }
        }
    }
}

fn first(values: &[Value]) -> String {
    match values {
        [] => "empty".into(),
        [value] => value.to_string(),
        [value, rest @ ..] => format!("{value} (+{} more)", rest.len()),
    }
}

fn reference(p: Property) -> String {
    let index = p.array_index.map_or_else(String::new, |i| format!("[{i}]"));
    format!(
        "{}:{}  property {}{index}",
        p.object_type, p.instance, p.property_id
    )
}
