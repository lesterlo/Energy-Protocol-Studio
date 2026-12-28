//! Independent wire fixtures including default/omitted fields.
use iec61850::{
    Value,
    goose::{Data, Vlan, decode},
};

fn tlv(tag: u8, data: &[u8]) -> Vec<u8> {
    let mut bytes = vec![tag, 0x82];
    bytes.extend((data.len() as u16).to_be_bytes());
    bytes.extend(data);
    bytes
}

fn frame(data: &[u8], count: u8) -> Vec<u8> {
    let mut bytes = vec![
        1, 12, 205, 1, 0, 1, 2, 0, 0, 0, 0, 1, 0x81, 0, 0xd9, 0x21, 0x88, 0xb8, 0x10, 1,
    ];
    let mut fields = vec![
        0x80, 3, b'c', b'b', b'1', 0x81, 2, 3, 232, 0x82, 2, b'd', b's', 0x84, 8, 0, 0, 0, 1, 128,
        0, 0, 0, 0x85, 1, 3, 0x86, 5, 0, 255, 255, 255, 255, 0x88, 1, 1, 0x89, 1, 255, 0x8a, 1,
        count,
    ];
    fields.extend(tlv(0xab, data));
    let pdu = tlv(0x61, &fields);
    bytes.extend((8 + pdu.len() as u16).to_be_bytes());
    bytes.extend([128, 0, 0, 0]);
    bytes.extend(pdu);
    bytes
}

#[test]
fn copies_nested_data_and_header_without_truncation() {
    let mut entries = vec![0x83, 1, 255, 0x85, 8, 128, 0, 0, 0, 0, 0, 0, 1];
    entries.extend(tlv(0xa1, &[0x84, 2, 6, 128, 0x89, 2, 0, 255]));
    let parsed = decode(&frame(&tlv(0xa2, &entries), 1)).unwrap();
    assert_eq!(parsed.src, [2, 0, 0, 0, 0, 1]);
    assert_eq!(parsed.dst, [1, 12, 205, 1, 0, 1]);
    assert_eq!(
        parsed.vlan,
        Some(Vlan {
            id: 0x921,
            priority: 6
        })
    );
    assert_eq!(
        (parsed.app_id, parsed.ttl_ms, parsed.timestamp_ms),
        (4097, 1000, 1500)
    );
    assert_eq!(
        (parsed.st_num, parsed.sq_num, parsed.conf_rev),
        (3, u32::MAX, 1)
    );
    assert_eq!(parsed.go_cb_ref, "cb1");
    assert_eq!(parsed.go_id, "");
    assert_eq!(parsed.data_set, "ds");
    assert!(parsed.simulation && parsed.nds_com && !parsed.test);
    assert_eq!(
        parsed.values,
        vec![Data::Structure(vec![
            Data::Scalar(Value::Boolean(true)),
            Data::Scalar(Value::Integer(i64::MIN + 1)),
            Data::Array(vec![
                Data::Scalar(Value::BitString("10".into())),
                Data::Octets(vec![0, 255])
            ])
        ])]
    );
    let json = serde_json::to_string(&parsed).unwrap();
    assert!(json.contains("\"-9223372036854775807\""));
}

#[test]
fn untagged_and_nonfinite() {
    let mut packet = frame(&[0x87, 5, 8, 127, 128, 0, 0], 1);
    packet.drain(12..16);
    let parsed = decode(&packet).unwrap();
    assert_eq!(parsed.vlan, None);
    assert_eq!(
        parsed.values,
        vec![Data::Scalar(Value::Float32(f32::INFINITY))]
    );
    assert!(serde_json::to_string(&parsed).unwrap().contains("\"inf\""));
}

#[test]
fn rejects_truncation_and_invalid_headers() {
    let valid = frame(&[0x83, 1, 1], 1);
    for len in 0..valid.len() {
        assert!(decode(&valid[..len]).is_err(), "length {len}");
    }
    for i in [16, 20, 21, 26, 29, 30, 31, 32, 44] {
        let mut malformed = valid.clone();
        malformed[i] ^= 255;
        assert!(decode(&malformed).is_err(), "offset {i}");
    }
    assert!(decode(&[0; 1519]).is_err());
}

#[test]
fn rejects_bad_data_lengths_unsupported_types_and_excessive_depth() {
    for invalid in [
        &[0x83, 0][..],
        &[0x83, 0x80, 0, 0],
        &[0x83, 0x82, 0xff, 0xff],
        &[0x84, 2, 8, 0],
        &[0x85, 9, 1, 2, 3, 4, 5, 6, 7, 8, 9],
        &[0x87, 5, 9, 0, 0, 0, 0],
        &[0x8a, 1, 0],
        &[0x91, 1, 0],
        &[0x80, 1, 0],
        &[0xa1, 1, 0xa2],
    ] {
        assert!(decode(&frame(invalid, 1)).is_err());
    }
    let mut data = vec![0x83, 1, 255];
    assert!(decode(&frame(&data, 2)).is_err());
    assert!(decode(&frame(&tlv(0xa2, &data.repeat(256)), 1)).is_err());
    for _ in 0..8 {
        data = tlv(0xa1, &data);
    }
    assert!(decode(&frame(&data, 1)).is_ok());
    assert!(decode(&frame(&tlv(0xa2, &data), 1)).is_err());
}

#[test]
fn simulator_has_independent_deterministic_streams() {
    use iec61850::goose::{STREAM_APP_IDS, Simulator};
    let mut lab = Simulator::default();
    let initial = lab.tick(0);
    assert_eq!(initial, Simulator::default().tick(0));
    assert_eq!(initial.len(), STREAM_APP_IDS.len());
    for (frame, app_id) in initial.iter().zip(STREAM_APP_IDS) {
        let parsed = decode(frame).unwrap();
        assert_eq!(parsed.app_id, app_id);
        assert!(parsed.simulation && parsed.test);
        assert_eq!((parsed.st_num, parsed.sq_num), (1, 0));
    }
    assert!(lab.tick(499).is_empty());
    lab.change_state(0);
    lab.skip_sequence(1);
    lab.set_paused(2, true);
    let update = lab.tick(500);
    assert_eq!(update.len(), 2);
    let trip = decode(&update[0]).unwrap();
    assert_eq!((trip.st_num, trip.sq_num), (2, 0));
    assert_eq!(trip.values[0], Data::Scalar(Value::Boolean(true)));
    assert_eq!(trip.timestamp_ms, 1_735_689_600_500);
    assert_eq!(decode(&update[1]).unwrap().sq_num, 2);
    let later = lab.tick(3000);
    assert_eq!(later.len(), 2);
    assert_eq!(trip.values, decode(&later[0]).unwrap().values);
    lab.set_paused(2, false);
    let resumed = lab.tick(3001);
    assert_eq!(resumed.len(), 1);
    let alarm = decode(&resumed[0]).unwrap();
    assert_eq!((alarm.app_id, alarm.st_num, alarm.sq_num), (0x1003, 1, 1));
    assert_eq!(alarm.vlan, None);
    for sq in 2..=256 {
        let packet = lab.tick(3001 + u64::from(sq) * 500).pop().unwrap();
        assert_eq!(decode(&packet).unwrap().sq_num, sq);
    }
}

#[test]
fn preserves_binary_time_width_and_bytes() {
    let packet = frame(&[0x8c, 4, 1, 2, 3, 4, 0x8c, 6, 5, 6, 7, 8, 9, 10], 2);
    assert_eq!(
        decode(&packet).unwrap().values,
        vec![
            Data::BinaryTime(vec![1, 2, 3, 4]),
            Data::BinaryTime(vec![5, 6, 7, 8, 9, 10]),
        ]
    );
}
