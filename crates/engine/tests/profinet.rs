use engine::profinet::*;

// Independently packed demo frame, without using the lab encoder.
fn reference() -> Frame {
    let fixture = "
        020000000001 020000000002 8100 c000 8892 c000
        808080 44454d4f a5 0000c041 a5 00002040 a5 0000a841 80
        0000000000000000000000000000000000 fe00 35 00";
    let hex = fixture.split_whitespace().collect::<String>();
    let raw = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    Frame::parse(
        Link {
            session: 42,
            number: 1,
        },
        16_000_000,
        raw,
    )
}

#[test]
fn demo_reference() {
    let mut f = reference();
    let expected = [
        ("DC voltage", "V", 24., 28),
        ("DC current", "A", 2.5, 33),
        ("Temperature", "°C", 21., 38),
    ];
    assert_eq!(f.key.as_ref().unwrap().vlan, Some(0));
    assert_eq!(f.key.as_ref().unwrap().frame_id, 0xc000);
    let points = f.decode(&Layout::Demo, Fcs::Stripped);
    assert_eq!(
        f.apdu.unwrap(),
        Apdu {
            cycle: 0xfe00,
            data_status: 0x35,
            transfer_status: 0
        }
    );
    assert_eq!(f.status, [0x80; 4]);
    assert_eq!(points.len(), expected.len());
    for (i, (p, (name, unit, value, start))) in points.iter().zip(expected).enumerate() {
        assert_eq!(p.name, name);
        assert_eq!(p.unit, unit);
        assert_eq!(p.slot, Some(1));
        let s = &p.sample;
        assert_eq!(s.bytes, start..start + 4);
        assert_eq!(s.quality_byte, Some(start - 1));
        assert_eq!(s.iops_byte, Some(42));
        assert_eq!(s.iocs, None);
        assert_eq!(s.value, Some(value));
        assert_eq!(s.quality, Quality::Good);
        for (code, want) in [
            (0, Quality::Invalid),
            (1, Quality::Unknown),
            (255, Quality::Unknown),
        ] {
            f.raw[start - 1] = code;
            let decoded = f.decode(&Layout::Demo, Fcs::Stripped);
            assert_eq!(decoded[i].sample.code, Some(code));
            assert_eq!(decoded[i].sample.quality, want);
            assert_eq!(
                decoded
                    .iter()
                    .filter(|v| v.sample.quality == Quality::Good)
                    .count(),
                2
            );
        }
        f.raw[start - 1] = 0xa5;
    }
}

#[test]
fn reject_wrong_format_or_direction() {
    let mut f = reference();
    f.decode(&Layout::DemoReturn, Fcs::Stripped);
    assert!(f.apdu.is_none());
    for offset in [23, 26, 43, 59] {
        let mut f = reference();
        f.raw[offset] ^= 1;
        assert!(f.decode(&Layout::Demo, Fcs::Stripped).is_empty());
        assert!(f.apdu.is_none());
    }
    f.raw[24..60].fill(0);
    f.decode(&Layout::DemoReturn, Fcs::Stripped);
    assert!(f.apdu.is_some());
    assert!(f.decode(&Layout::Demo, Fcs::Stripped).is_empty());
    assert!(f.apdu.is_none());
}

#[test]
fn independent_status_checks() {
    let mut f = reference();
    f.raw[42] = 0;
    let points = f.decode(&Layout::Demo, Fcs::Stripped);
    assert_eq!(points.len(), 3);
    assert!(points.iter().all(|p| p.sample.quality == Quality::BadIops));
    for (offset, bad) in [(62, 0x31), (62, 0x25), (62, 0x34), (62, 0xb5), (63, 1)] {
        let mut f = reference();
        f.raw[offset] = bad;
        let points = f.decode(&Layout::Demo, Fcs::Stripped);
        assert_eq!(points.len(), 3);
        assert!(points.iter().all(|p| p.sample.quality == Quality::BadApdu));
    }
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut f = reference();
        f.raw[28..32].copy_from_slice(&bad.to_le_bytes());
        let s = &f.decode(&Layout::Demo, Fcs::Stripped)[0].sample;
        assert_eq!(s.quality, Quality::NonFinite);
        assert_eq!(s.value, None);
    }
}

#[test]
fn supported_encapsulation_and_explicit_fcs() {
    let mut f = reference();
    for i in 0..f.raw.len() {
        let mut part = Frame::parse(f.link, 0, f.raw[..i].to_vec());
        assert!(part.decode(&Layout::Demo, Fcs::Stripped).is_empty());
        assert!(part.apdu.is_none());
    }
    assert!(f.decode(&Layout::Raw, Fcs::Stripped).is_empty());
    assert!(f.decode(&Layout::Demo, Fcs::Unknown).is_empty());
    assert!(f.decode(&Layout::Demo, Fcs::Included).is_empty());
    for (pos, word) in [
        (12, 0x88a8u16),
        (16, 0x8100),
        (14, 4095),
        (18, 0x8000),
        (18, 0xfefe),
        (18, 0xfc01),
    ] {
        let mut raw = f.raw.clone();
        raw[pos..pos + 2].copy_from_slice(&word.to_be_bytes());
        let mut other = Frame::parse(f.link, 0, raw);
        assert!(other.decode(&Layout::Demo, Fcs::Stripped).is_empty());
        assert!(other.reason.is_some());
    }
    f.raw.drain(12..16);
    let mut f = Frame::parse(f.link, 0, f.raw);
    assert_eq!(f.key.as_ref().unwrap().vlan, None);
    assert_eq!(f.decode(&Layout::Demo, Fcs::Stripped).len(), 3);
    f.raw.extend([0, 0, 0x35, 0]);
    assert!(f.decode(&Layout::Demo, Fcs::Stripped).is_empty());
    assert!(f.apdu.is_none());
    assert_eq!(f.decode(&Layout::Demo, Fcs::Included).len(), 3);
    assert_eq!(f.apdu.unwrap().cycle, 0xfe00);
}

// Generated with the Go wire codec in scripts/profinet-m1/fixture_test.go.
// Synthetic timestamps are 8 ms apart. This does not test physical scheduling.
#[test]
fn replay_virtual_controller_by_mac_direction() {
    use std::time::{Duration, Instant};
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/profinet-virtual.pcap");
    let monitor = Monitor::new().unwrap();
    let send = |cmd| {
        monitor
            .submit(cmd)
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap()
    };
    send(Command::Replay(path, Fcs::Stripped));
    let started = Instant::now();
    while monitor.snapshot().running {
        assert!(started.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
    let raw = monitor.snapshot();
    assert!(raw.eof && raw.samples.is_empty());
    assert_eq!(raw.streams.len(), 2);
    for s in &raw.streams {
        assert_eq!((s.key.frame_id, s.key.vlan, s.frames), (0xc000, Some(0), 3));
        let layout = match (s.key.src.as_str(), s.key.dst.as_str()) {
            ("02:00:00:00:00:02", "02:00:00:00:00:01") => Layout::Demo,
            ("02:00:00:00:00:01", "02:00:00:00:00:02") => Layout::DemoReturn,
            _ => panic!("unexpected virtual endpoints"),
        };
        send(Command::Map(s.id, layout));
    }
    let s = monitor.snapshot();
    assert_eq!(
        (s.stats.frames, s.stats.malformed, s.stats.dropped),
        (6, 0, 0)
    );
    assert_eq!(
        (s.stats.gaps, s.stats.duplicates, s.stats.reordered),
        (0, 0, 0)
    );
    assert_eq!(s.samples.len(), 9);
    let input = s.streams.iter().find(|v| v.layout == Layout::Demo).unwrap();
    let expected = [26., 2.5, 21.];
    assert_eq!(input.watch.len(), expected.len());
    for (w, value) in input.watch.iter().zip(expected) {
        let r = &w.latest;
        assert_eq!(r.quality, Quality::Good);
        assert_eq!(r.value, Some(value));
        assert_eq!((r.code, r.iops), (Some(0xa5), Some(0x80)));
    }
    assert!(s.samples.iter().any(|r| r.point == 0
        && r.sample.code == Some(0)
        && r.sample.iops == Some(0)
        && r.sample.value.is_none()
        && r.sample.quality == Quality::BadIops));
    for f in &s.frames {
        assert!(f.apdu.unwrap().usable());
        assert_eq!(f.status.len(), 4);
        if f.stream_id != Some(input.id) {
            assert_eq!(f.raw.len(), 64);
            assert_eq!(f.raw[24..60], [0; 36]);
        }
    }
}
