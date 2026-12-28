use super::*;
use iec61850::goose::{Simulator, Vlan, decode};
use std::{thread, time::Duration};

fn frame() -> Frame {
    decode(&Simulator::default().tick(0)[0]).unwrap()
}

#[test]
fn counters_expiry_and_recovery() {
    let mut s = Snapshot::default();
    let mut f = frame();
    f.sq_num = u32::MAX;
    f.st_num = u32::MAX;
    f.ttl_ms = 1000;
    let t = Instant::now();
    s.ingest(f.clone(), t);
    f.sq_num = 1;
    s.ingest(f.clone(), t);
    f.st_num = 1;
    f.sq_num = 0;
    s.ingest(f.clone(), t);
    assert_eq!(s.stats.gaps, 0);
    assert_eq!(s.stats.state_changes, 1);
    f.sq_num = 3;
    f.conf_rev += 1;
    s.ingest(f.clone(), t);
    assert_eq!(s.streams[0].health, Health::Gap);
    assert_eq!(s.stats.gaps, 1);
    assert_eq!(s.stats.configuration_changes, 1);
    s.age(t + Duration::from_millis(999));
    assert_eq!(s.stats.expired, 0);
    s.age(t + Duration::from_secs(1));
    s.age(t + Duration::from_secs(2));
    assert_eq!(s.stats.expired, 1);
    assert_eq!(s.streams[0].health, Health::Expired);
    f.sq_num = 4;
    s.ingest(f, t + Duration::from_secs(3));
    assert_eq!(s.stats.recoveries, 1);
    assert_eq!(s.streams[0].health, Health::Healthy);
    assert_eq!(s.streams[0].age_ms, 0);
    assert_eq!(s.streams[0].frames, 5);
}

#[test]
fn identity_capacity_and_csv() {
    let mut s = Snapshot::default();
    s.start(Source::Lab);
    let mut f = frame();
    f.go_cb_ref = " =untrusted,reference".into();
    f.vlan = None;
    let t = Instant::now();
    s.ingest(f.clone(), t);
    f.vlan = Some(Vlan { id: 0, priority: 1 });
    s.ingest(f.clone(), t);
    f.vlan.as_mut().unwrap().priority = 2;
    s.ingest(f.clone(), t);
    f.src[1] ^= 1;
    s.ingest(f.clone(), t);
    f.dst[1] ^= 1;
    s.ingest(f.clone(), t);
    assert_eq!(s.streams.len(), 4);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.csv");
    s.export_csv(&path).unwrap();
    let mut csv = csv::Reader::from_path(&path).unwrap();
    let row = csv.records().nth(1).unwrap().unwrap();
    assert_eq!(&row[0], "lab");
    assert_eq!(&row[3], "' =untrusted,reference");
    for id in 0..MAX_STREAMS + 1 {
        f.app_id = id as u16;
        s.ingest(f.clone(), t);
    }
    assert_eq!(s.streams.len(), MAX_STREAMS);
    assert!(s.stats.over_capacity > 0);
    for _ in 0..MAX_EVENTS {
        s.event(None, "test", "event", false);
    }
    assert_eq!(s.events.len(), MAX_EVENTS);
    assert_eq!(s.events.front().unwrap().kind, "test");
}

#[test]
fn malformed_frame_retains_latest() {
    let shared = Arc::new(std::sync::Mutex::new(Snapshot::default()));
    worker::receive(&Simulator::default().tick(0)[0], Instant::now(), &shared);
    worker::receive(&[], Instant::now(), &shared);
    let s = shared.lock().unwrap();
    assert_eq!(s.streams.len(), 1);
    assert_eq!(s.stats.malformed, 1);
    assert_eq!(s.events.back().unwrap().kind, "malformed");
}

#[test]
fn lab_controls_are_isolated() {
    let m = Monitor::new().unwrap();
    let send = |c| m.submit(c).recv_timeout(Duration::from_secs(2)).unwrap();
    let wait = |done: fn(&Snapshot) -> bool| {
        let t = Instant::now();
        while !done(&m.snapshot()) {
            assert!(t.elapsed() < Duration::from_secs(6), "lab timeout");
            thread::sleep(Duration::from_millis(10));
        }
    };
    assert!(!m.snapshot().running);
    assert!(send(Command::Reset).is_err());
    assert!(send(Command::Start(String::new())).is_err());
    send(Command::Lab).unwrap();
    wait(|s| s.streams.len() == 3);
    assert!(send(Command::Start("unused".into())).is_err());
    let id = m.snapshot().streams[0].id;
    send(Command::ChangeState(id)).unwrap();
    wait(|s| s.stats.state_changes == 1);
    send(Command::SequenceGap(id)).unwrap();
    wait(|s| s.stats.gaps == 1);
    send(Command::Pause(id, true)).unwrap();
    wait(|s| s.stats.expired == 1);
    send(Command::Pause(id, false)).unwrap();
    wait(|s| s.stats.recoveries == 1);
    send(Command::Reset).unwrap();
    wait(|s| s.streams.len() == 3);
    assert!(send(Command::Pause(id, true)).is_err());
    assert_eq!(m.snapshot().stats.gaps, 0);
    send(Command::Stop).unwrap();
    assert!(!m.snapshot().running);
    assert_eq!(m.snapshot().streams.len(), 3);
}

#[test]
fn short_ttl_uses_packet_arrival_and_rejects_old_data() {
    let mut s = Snapshot::default();
    let mut f = frame();
    let t = Instant::now() - Duration::from_secs(1);
    f.ttl_ms = 3;
    for i in 0..=10 {
        f.sq_num = i;
        s.ingest(f.clone(), t + Duration::from_millis(i as u64));
    }
    s.ingest(f.clone(), t + Duration::from_millis(11));
    f.sq_num = 8;
    s.ingest(f.clone(), t + Duration::from_millis(12));
    assert_eq!(s.stats.duplicates, 1);
    assert_eq!(s.stats.out_of_order, 1);
    assert_eq!(s.stats.expired, 0);
    assert_eq!(s.streams[0].frame.sq_num, 10);
    f.sq_num = 11;
    s.ingest(f, t + Duration::from_millis(13));
    assert_eq!(s.stats.expired, 1);
    assert_eq!(s.stats.recoveries, 1);
    assert_eq!(s.stats.gaps, 0);
}
