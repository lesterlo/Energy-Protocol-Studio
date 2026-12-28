use super::*;
use std::{
    fs,
    time::{Duration, Instant},
};

fn send(m: &Monitor, cmd: Command) -> Result<(), String> {
    m.submit(cmd).recv_timeout(Duration::from_secs(2)).unwrap()
}

fn wait(m: &Monitor, predicate: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let start = Instant::now();
    loop {
        let s = m.snapshot();
        if predicate(&s) {
            return s;
        }
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "monitor timeout: {:?}",
            s.events.back()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn deterministic_replay_after_eof() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("lab.pcap");
    write_lab_pcap(&path).unwrap();
    let m = Monitor::new().unwrap();
    assert!(m.snapshot().source.is_none());
    send(&m, Command::Replay(path, Fcs::Unknown)).unwrap();
    assert!(send(&m, Command::Lab).is_err());
    send(&m, Command::Pause(true)).unwrap();
    let paused = m.snapshot().now_ns;
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(m.snapshot().now_ns, paused);
    send(&m, Command::Pause(false)).unwrap();
    let raw = wait(&m, |s| s.eof);
    assert_eq!(raw.fcs, Fcs::Stripped);
    assert!(raw.samples.is_empty());
    assert_eq!(raw.frames.len(), 58);
    assert!(raw.frames.iter().all(|f| f.apdu.is_none()));
    assert_eq!(raw.streams.len(), 2);
    let mut lab = Snapshot::default();
    lab.start(Source::Lab, Fcs::Stripped, lab::EPOCH_NS);
    for (r, f) in raw.frames.iter().zip(lab_scenario()) {
        assert_eq!((r.link, r.time_ns, &r.raw), (f.link, f.time_ns, &f.raw));
        lab.ingest(f.time_ns, f.raw);
    }
    let id = raw.streams[0].id;
    send(&m, Command::Map(id, Layout::Demo)).unwrap();
    send(&m, Command::Map(raw.streams[1].id, Layout::DemoReturn)).unwrap();
    let s = m.snapshot();
    assert_eq!(s.now_ns, raw.now_ns);
    assert_eq!(s.now_ns, lab.now_ns);
    assert_eq!(s.samples.len(), 26 * 3);
    for (a, b) in s.samples.iter().zip(&lab.samples) {
        assert_eq!(a.sample, b.sample);
    }
    assert!(s.events.iter().any(|e| e.message.contains("stale")));
    assert!(s.events.iter().any(|e| e.message.contains("recovered")));
    assert_eq!(s.streams[0].gaps, 2);
    assert_eq!(s.streams[0].wraps, 1);
    assert_eq!(s.streams[1].watch.len(), 0);
    assert_eq!(s.frames.back().unwrap().status, [0x80; 4]);
    assert_eq!(s.frames.back().unwrap().raw.len(), 64);
    assert!(
        s.samples
            .iter()
            .any(|r| r.sample.quality == Quality::Invalid)
    );
    assert!(
        s.samples
            .iter()
            .any(|r| r.sample.quality == Quality::BadIops)
    );
    assert!(
        s.samples
            .iter()
            .any(|r| r.sample.quality == Quality::BadApdu)
    );
    assert_eq!(s.streams[0].watch[0].latest.quality, Quality::Good);
    assert!(lab.events.iter().any(|e| e.message.contains("stale")));
    assert!(lab.events.iter().any(|e| e.message.contains("recovered")));
    send(&m, Command::Map(id, Layout::Raw)).unwrap();
    assert!(m.snapshot().samples.is_empty());
    assert_eq!(m.snapshot().stats.gaps, 0);
    send(&m, Command::Reset).unwrap();
    let reset = m.snapshot();
    assert!(reset.frames.is_empty() && reset.events.is_empty() && reset.source.is_none());
    assert_eq!(reset.stats.frames, 0);
    assert!(send(&m, Command::Pin(Some(raw.frames[0].link))).is_err());
    assert!(send(&m, Command::Map(id, Layout::Demo)).is_err());
}

#[test]
fn lab_stop_restart_and_interruption() {
    let m = Monitor::new().unwrap();
    send(&m, Command::Lab).unwrap();
    let first = wait(&m, |s| s.streams.len() == 2);
    assert!(send(&m, Command::Reset).is_err());
    send(&m, Command::Fault(Fault::Interrupted)).unwrap();
    let stale = wait(&m, |s| s.streams[0].stale);
    assert!(stale.streams[0].watch[0].stale);
    assert!(!stale.streams[1].stale);
    send(&m, Command::Fault(Fault::Normal)).unwrap();
    wait(&m, |s| !s.streams[0].stale);
    send(&m, Command::Stop).unwrap();
    let frozen = m.snapshot();
    assert!(!frozen.running);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(frozen.now_ns, m.snapshot().now_ns);
    send(&m, Command::Lab).unwrap();
    let restarted = wait(&m, |s| s.streams.len() == 2);
    assert_ne!(restarted.session, first.session);
    assert_ne!(restarted.streams[0].id, first.streams[0].id);
    assert!(restarted.frame(first.frames[0].link).is_none());
    assert_eq!(restarted.frames[0].raw, first.frames[0].raw);
}

fn record(n: u64, fault: Fault) -> Vec<u8> {
    lab::cycle(n, fault).next().unwrap()
}

#[test]
fn preserve_last_good_through_quality_and_timing_faults() {
    let mut s = Snapshot::default();
    s.start(Source::Lab, Fcs::Stripped, 0);
    s.ingest(0, record(0, Fault::Normal));
    let good = s.streams[0].watch[0].latest.clone();
    for (n, fault) in [
        (1, Fault::BadIops),
        (2, Fault::InvalidQuality),
        (3, Fault::InvalidApdu),
    ] {
        s.ingest(n * lab::PERIOD_NS, record(n, fault));
        assert_eq!(s.streams[0].watch[0].good.as_ref(), Some(&good));
    }
    assert!(s.streams[0].watch[0].stale);
    assert!(!s.streams[0].stale);
    for (ms, cycle) in [(65, 3), (80, 2)] {
        s.ingest(ms * 1_000_000, record(cycle, Fault::Normal));
        assert_eq!(s.streams[0].watch[0].good.as_ref(), Some(&good));
    }
    assert_eq!(
        (s.stats.wraps, s.stats.duplicates, s.stats.reordered),
        (1, 1, 1)
    );
    s.ingest(100_000_000, record(6, Fault::Normal));
    assert_eq!(s.streams[0].interval_ns, Some(20_000_000));
    assert_eq!(s.stats.gaps, 1);
    assert!(!s.streams[0].watch[0].stale);
    s.ingest(50_000_000, record(7, Fault::Normal));
    assert_eq!(s.now_ns, 100_000_000);
    assert_eq!(s.frames.back().unwrap().time_ns, 50_000_000);
    assert!(
        s.frames
            .back()
            .unwrap()
            .reason
            .as_ref()
            .unwrap()
            .contains("Backward")
    );
    assert_eq!(s.streams[0].watch[0].latest.time_ns, 100_000_000);
    s.ingest(2_200_000_000, record(6, Fault::Normal));
    assert_eq!(s.streams[0].watch[0].latest.time_ns, 2_200_000_000);
    assert_eq!(s.stats.duplicates, 1);
}

fn capture_bytes(little: bool, nanos: bool) -> Vec<u8> {
    let word = |x: u32| {
        if little {
            x.to_le_bytes()
        } else {
            x.to_be_bytes()
        }
    };
    let mut bytes = [
        if nanos { 0xa1b23c4d } else { 0xa1b2c3d4 },
        if little { 0x00040002 } else { 0x00020004 },
        0,
        0,
        65535,
        1,
        123,
        456,
        64,
        64,
    ]
    .map(word)
    .concat();
    bytes.extend(record(0, Fault::Normal));
    bytes
}

#[test]
fn classic_pcap_formats_and_bounds() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sample.pcap");
    let load = |b: &[u8]| {
        fs::write(&path, b).unwrap();
        let mut c = pcap::Capture::open(&path, Fcs::Unknown)?;
        assert_eq!(c.fcs, Fcs::Unknown);
        c.next()
    };
    for little in [false, true] {
        for nanos in [false, true] {
            let b = capture_bytes(little, nanos);
            let (ns, raw) = load(&b).unwrap().unwrap();
            assert_eq!(ns, 123_000_000_000 + if nanos { 456 } else { 456_000 });
            assert_eq!(raw, record(0, Fault::Normal));
            assert!(load(&b[..b.len() - 1]).is_err());
            assert!(load(&b[..30]).is_err());
        }
    }
    for (pos, v) in [
        (0, 0x0a0d0d0au32),
        (4, 1),
        (16, 10),
        (20, 113),
        (20, 0x14000001),
        (28, 1_000_000),
        (32, 1),
        (32, 1523),
        (36, 65),
    ] {
        let mut b = capture_bytes(true, false);
        b[pos..pos + 4].copy_from_slice(&v.to_le_bytes());
        assert!(load(&b).is_err());
    }
    let file = fs::File::create(&path).unwrap();
    file.set_len(64 * 1024 * 1024 + 1).unwrap();
    assert!(pcap::Capture::open(&path, Fcs::Unknown).is_err());
    let scenario = tmp.path().join("scenario.pcap");
    write_lab_pcap(&scenario).unwrap();
    assert!(pcap::Capture::open(&scenario, Fcs::Included).is_err());
}

#[test]
fn bounded_history_and_reanalysis() {
    let mut s = Snapshot::default();
    s.start(Source::Lab, Fcs::Stripped, 0);
    for n in 0..3600 {
        s.ingest(
            n * lab::PERIOD_NS,
            record(
                n,
                if n % 2 == 0 {
                    Fault::BadIops
                } else {
                    Fault::Normal
                },
            ),
        );
    }
    assert_eq!(
        (s.frames.len(), s.samples.len(), s.events.len()),
        (256, 10_000, 1000)
    );
    assert_eq!(s.stats.expired_frames, 3344);
    assert_eq!(s.stats.expired_samples, 3600 * 3 - 10_000);
    assert!(s.stats.expired_events > 0);

    s.start(Source::Replay("test".into()), Fcs::Stripped, 0);
    let mut raw = record(0, Fault::Normal);
    raw.pop();
    s.ingest(0, raw);
    let id = s.streams[0].id;
    for _ in 0..3 {
        s.map(id, Layout::Demo).unwrap();
        assert_eq!(s.stats.malformed, 1);
        assert!(s.streams[0].watch.is_empty());
        s.map(id, Layout::Raw).unwrap();
    }
    for i in 1..=257u16 {
        let mut raw = record(0, Fault::Normal);
        raw[18..20].copy_from_slice(&(0xc000 + i).to_be_bytes());
        s.ingest(u64::from(i), raw);
    }
    assert_eq!(s.streams.len(), 256);
    assert_eq!(s.stats.dropped, 2);
    assert!(s.frames.iter().all(|f| f.stream_id != Some(id)));
    s.map(id, Layout::Demo).unwrap();
    assert_eq!(s.streams[0].age_ns, 257);
    for i in 1..85 {
        s.map(s.streams[i].id, Layout::Demo).unwrap();
    }
    assert!(s.map(s.streams[85].id, Layout::Demo).is_err());
}

#[test]
fn cancellable_during_long_capture_gap() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("gap.pcap");
    let mut bytes = capture_bytes(true, true);
    let mut second = bytes[24..].to_vec();
    second[..4].copy_from_slice(&u32::MAX.to_le_bytes());
    bytes.extend(second);
    fs::write(&path, bytes).unwrap();
    let m = Monitor::new().unwrap();
    send(&m, Command::Replay(path, Fcs::Unknown)).unwrap();
    let raw = wait(&m, |s| s.stats.frames == 1);
    assert!(send(&m, Command::Map(raw.streams[0].id, Layout::Demo)).is_err());
    send(&m, Command::Stop).unwrap();
    assert_eq!(m.snapshot().stats.frames, 1);
}

#[test]
fn manual_types_padding_and_status_masks() {
    let mut raw = record(1, Fault::Normal);
    let data = &mut raw[20..];
    data[..2].copy_from_slice(&2300u16.to_be_bytes());
    data[2..4].copy_from_slice(&(-1234i16).to_le_bytes());
    data[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    data[8..12].copy_from_slice(&(-10i32).to_be_bytes());
    data[12..16].copy_from_slice(&3.5f32.to_le_bytes());
    data[16] = 0x40;
    data[17] = 0x20;
    data[18] = 0;
    let mut f = Frame::parse(
        Link {
            session: 1,
            number: 1,
        },
        0,
        raw,
    );
    let mut m = Mapping {
        bytes: 19,
        padding: 21,
        direction: Direction::Output,
        period_ms: Some(16),
        points: Vec::new(),
    };
    for (offset, kind, little_endian) in [
        (0, Kind::U16, false),
        (2, Kind::I16, true),
        (4, Kind::U32, true),
        (8, Kind::I32, false),
        (12, Kind::F32, true),
        (16, Kind::Bit(6), false),
        (16, Kind::Bit(7), false),
    ] {
        m.points.push(Point {
            name: format!("{kind:?}"),
            offset,
            kind,
            little_endian,
            unit: String::new(),
            scale: if offset == 0 { 0.1 } else { 1. },
            iops: Some(Status {
                offset: 17,
                mask: 0x20,
            }),
            iocs: Some(Status {
                offset: 18,
                mask: 4,
            }),
        });
    }
    let points = f.decode(&Layout::Manual(m.clone()), Fcs::Stripped);
    assert_eq!(points.len(), 7);
    for (p, v) in points
        .iter()
        .zip([230., -1234., 4294967295., -10., 3.5, 1., 0.])
    {
        assert_eq!(p.sample.value, Some(v));
        assert_eq!(p.sample.quality, Quality::Good);
        assert_eq!(p.sample.iops_good, Some(true));
        assert_eq!(p.sample.iocs_good, Some(false));
    }
    f.raw[37] = 0;
    f.raw[38] = 4;
    m.points[0].iops = None;
    let points = f.decode(&Layout::Manual(m.clone()), Fcs::Stripped);
    assert_eq!(points[0].sample.quality, Quality::Unknown);
    assert_eq!(points[1].sample.quality, Quality::BadIops);
    assert_eq!(points[1].sample.iocs_good, Some(true));
    m.padding += 1;
    assert!(f.decode(&Layout::Manual(m), Fcs::Stripped).is_empty());
    assert!(f.apdu.is_none());
}

#[test]
fn manual_rejects_bad_mappings_before_mutating_history() {
    let mut s = Snapshot::default();
    s.start(Source::Replay("raw".into()), Fcs::Stripped, 0);
    s.ingest(0, record(0, Fault::Normal));
    let id = s.streams[0].id;
    let m = Mapping {
        bytes: 40,
        ..Mapping::default()
    };
    s.map(id, Layout::Manual(m.clone())).unwrap();
    assert_eq!(s.samples.len(), 1);
    assert_eq!(s.streams[0].watch[0].good, None);
    s.age(5_000_000_000);
    assert!(!s.streams[0].stale);
    for bad in [
        Mapping {
            bytes: usize::MAX,
            ..m.clone()
        },
        Mapping {
            padding: usize::MAX,
            ..m.clone()
        },
        Mapping {
            period_ms: Some(0),
            ..m.clone()
        },
        Mapping {
            period_ms: Some(2048),
            ..m.clone()
        },
        Mapping {
            points: Vec::new(),
            ..m.clone()
        },
        Mapping {
            points: vec![
                Point::default(),
                Point {
                    name: "Other".into(),
                    ..Point::default()
                },
            ],
            ..m.clone()
        },
    ] {
        assert!(s.map(id, Layout::Manual(bad)).is_err());
    }
    for p in [
        Point {
            scale: f64::INFINITY,
            ..Point::default()
        },
        Point {
            offset: usize::MAX,
            ..Point::default()
        },
        Point {
            offset: 39,
            ..Point::default()
        },
        Point {
            kind: Kind::Bit(8),
            ..Point::default()
        },
        Point {
            iops: Some(Status { offset: 2, mask: 0 }),
            ..Point::default()
        },
        Point {
            iops: Some(Status {
                offset: 1,
                mask: 128,
            }),
            ..Point::default()
        },
        Point {
            iocs: Some(Status {
                offset: 40,
                mask: 128,
            }),
            ..Point::default()
        },
        Point {
            iops: Some(Status {
                offset: 3,
                mask: 128,
            }),
            iocs: Some(Status {
                offset: 3,
                mask: 128,
            }),
            ..Point::default()
        },
    ] {
        let invalid = Layout::Manual(Mapping {
            points: vec![p],
            ..m.clone()
        });
        assert!(s.map(id, invalid.clone()).is_err());
        assert!(record_frame().decode(&invalid, Fcs::Stripped).is_empty());
    }
    assert_eq!(s.samples.len(), 1);
    assert_eq!(s.streams[0].layout, Layout::Manual(m));
}

fn record_frame() -> Frame {
    Frame::parse(
        Link {
            session: 1,
            number: 1,
        },
        0,
        record(0, Fault::Normal),
    )
}

#[test]
fn pinned_evidence_and_csv_record_numbers_survive_eviction() {
    let mut s = Snapshot::default();
    s.start(Source::Lab, Fcs::Stripped, 0);
    s.ingest(0, record(0, Fault::Normal));
    let sample = s.streams[0].watch[0].latest.clone();
    let pinned = s.frames[0].clone();
    s.pinned = Some(pinned.clone());
    for n in 1..300 {
        s.ingest(n * lab::PERIOD_NS, record(n, Fault::Normal));
    }
    assert_eq!(s.frame(sample.link).unwrap().raw, pinned.raw);
    assert_eq!(
        s.frame(sample.link).unwrap().raw[sample.bytes.clone()],
        24f32.to_le_bytes()
    );
    assert_eq!(
        s.frame(sample.link).unwrap().raw[sample.quality_byte.unwrap()],
        0xa5
    );
    assert_eq!(
        s.frame(sample.link).unwrap().raw[sample.iops_byte.unwrap()],
        0x80
    );
    assert_eq!(s.frames.front().unwrap().link.number, 45);
    let saved = s.clone();
    s.pinned = None;
    assert!(s.frame(sample.link).is_none());

    let tmp = tempfile::tempdir().unwrap();
    let csv = tmp.path().join("samples.csv");
    let pcap = tmp.path().join("frames.pcap");
    let exporter = std::thread::spawn(move || {
        saved.export_csv(&csv).unwrap();
        saved.export_pcap(&pcap).unwrap();
        (csv, pcap)
    });
    for n in 300..600 {
        s.ingest(n * lab::PERIOD_NS, record(n, Fault::Normal));
    }
    let (csv, pcap) = exporter.join().unwrap();
    let mut c = pcap::Capture::open(&pcap, Fcs::Unknown).unwrap();
    assert_eq!(c.fcs, Fcs::Stripped);
    for n in std::iter::once(0).chain(44..300) {
        let (ns, raw) = c.next().unwrap().unwrap();
        assert_eq!(ns, n * lab::PERIOD_NS);
        assert_eq!(raw, record(n, Fault::Normal));
    }
    assert!(c.next().unwrap().is_none());
    let mut reader = csv::Reader::from_path(csv).unwrap();
    let headers = reader.headers().unwrap().clone();
    let column = |name: &str| headers.iter().position(|v| v == name).unwrap();
    let mut count = 0;
    for r in reader.records() {
        let r = r.unwrap();
        let n = r[column("frame")].parse::<u64>().unwrap();
        let expected = match n {
            1 => "1".into(),
            2..=44 => "expired".into(),
            _ => (n - 43).to_string(),
        };
        assert_eq!(&r[column("pcap_record")], expected);
        assert_eq!(&r[column("expired_frames")], "44");
        assert_eq!(&r[column("session")], "1");
        count += 1;
    }
    assert_eq!(count, 257 + 300 * 3);
}

#[test]
fn pin_commands_and_safe_manual_csv() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("input.pcap");
    fs::write(&path, capture_bytes(true, true)).unwrap();
    let m = Monitor::new().unwrap();
    send(&m, Command::Replay(path, Fcs::Stripped)).unwrap();
    let raw = wait(&m, |s| s.eof);
    send(&m, Command::Pin(Some(raw.frames[0].link))).unwrap();
    let mapping = Mapping {
        bytes: 40,
        points: vec![Point {
            name: "=a,\"b\"".into(),
            unit: "@unit".into(),
            ..Point::default()
        }],
        ..Mapping::default()
    };
    send(&m, Command::Map(raw.streams[0].id, Layout::Manual(mapping))).unwrap();
    let mapped = m.snapshot();
    assert!(mapped.pinned.as_ref().unwrap().apdu.is_some());
    assert!(raw.frames[0].apdu.is_none());
    assert!(
        send(
            &m,
            Command::Pin(Some(Link {
                session: raw.session,
                number: 99
            }))
        )
        .is_err()
    );
    assert_eq!(m.snapshot().pinned.unwrap().link, raw.frames[0].link);
    send(&m, Command::Pin(None)).unwrap();
    assert!(m.snapshot().pinned.is_none());
    let path = tmp.path().join("out.csv");
    mapped.export_csv(&path).unwrap();
    let mut reader = csv::Reader::from_path(path).unwrap();
    let rows = reader.records().collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[1].iter().any(|v| v == "'=a,\"b\""));
    assert!(rows[1].iter().any(|v| v == "'@unit"));
    assert!(mapped.export_csv(tmp.path()).is_err());
    assert!(mapped.export_pcap(tmp.path()).is_err());
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
}

#[test]
fn scenario_writer_preserves_existing_files() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("existing.pcap");
    fs::write(&path, b"existing evidence").unwrap();
    assert!(write_lab_pcap(&path).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"existing evidence");
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);

    let mut s = Snapshot::default();
    s.start(Source::Lab, Fcs::Stripped, 0);
    s.ingest(0, record(0, Fault::Normal));
    s.export_pcap(&path).unwrap();
    assert!(pcap::Capture::open(&path, Fcs::Unknown).is_ok());
}
