use engine::{Command, Point, Profile, Reply, Sample, Session, export_csv, quality_label};
use iec61850::Fixture;
use std::{
    net::TcpListener,
    thread,
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_secs(3);

fn send(session: &Session, cmd: Command) -> Result<Reply, String> {
    session.submit(cmd).recv_timeout(WAIT).unwrap()
}

fn profile(port: u16) -> Profile {
    Profile {
        name: "Station".into(),
        host: "127.0.0.1".into(),
        port,
        poll_ms: 100,
        ..Profile::default()
    }
}

fn point(name: &str) -> Point {
    Point {
        reference: format!("SyntheticLD0/GGIO1.Values.{name}"),
        fc: "MX".into(),
    }
}

fn read(session: &Session, point: Point) -> Sample {
    let Reply::Sample(sample) = send(session, Command::Read(point)).unwrap() else {
        panic!()
    };
    sample
}

fn until(done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < WAIT, "timeout waiting for state change");
        thread::sleep(Duration::from_millis(10));
    }
}

fn start() -> (Fixture, u16) {
    for _ in 0..5 {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        if let Ok(server) = Fixture::start(port) {
            return (server, port);
        }
    }
    panic!("Cannot bind loopback fixture");
}

#[test]
fn persist_lock_and_validate() {
    let dir = tempfile::tempdir().unwrap();
    let s = Session::open(dir.path().to_owned()).unwrap();
    assert!(Session::open(dir.path().to_owned()).is_err());
    for p in [
        Profile {
            host: "http://host".into(),
            ..profile(102)
        },
        Profile {
            host: "999.1.1.1".into(),
            ..profile(102)
        },
        Profile {
            poll_ms: 0,
            ..profile(102)
        },
        Profile {
            request_ms: 60001,
            ..profile(102)
        },
        Profile {
            name: "  ".into(),
            ..profile(102)
        },
        profile(0),
    ] {
        assert!(send(&s, Command::Save(p)).is_err());
    }
    assert!(
        s.submit_mcp(Command::Save(profile(102)))
            .recv_timeout(WAIT)
            .unwrap()
            .is_err()
    );
    assert!(
        s.snapshot()
            .log
            .last()
            .is_some_and(|l| l.source == "MCP" && l.error)
    );
    send(&s, Command::Save(profile(102))).unwrap();
    assert!(send(&s, Command::Save(profile(102))).is_err());
    let mut saved = s.snapshot().profiles.remove(0);
    assert!(!saved.id.is_empty());
    saved.name = "Updated".into();
    send(&s, Command::Save(saved.clone())).unwrap();
    drop(s);
    let s = Session::open(dir.path().to_owned()).unwrap();
    assert_eq!(s.snapshot().profiles, vec![saved.clone()]);
    assert!(
        s.submit_mcp(Command::Delete(saved.id.clone()))
            .recv_timeout(WAIT)
            .unwrap()
            .is_err()
    );
    send(&s, Command::Delete(saved.id)).unwrap();
    for i in 0..600 {
        s.log_mcp(&i.to_string());
    }
    let log = s.snapshot().log;
    assert_eq!(log.len(), 500);
    assert_eq!(log[0].message, "100");
    drop(s);
    let file = dir.path().join("profiles.json");
    std::fs::write(&file, "invalid").unwrap();
    assert!(Session::open(dir.path().to_owned()).is_err());
    assert_eq!(std::fs::read_to_string(file).unwrap(), "invalid");
}

#[test]
fn mappings_and_safe_constraints() {
    assert_eq!(
        Point::from_mms("SyntheticLD0", "GGIO1$MX$Values$nested$f"),
        Some(point("nested.f"))
    );
    for name in [
        "GGIO1",
        "GGIO1$MX",
        "GGIO1$MX$Values",
        "GGIO1$CO$Pos$SBO",
        "LLN0$RP$Events$RptEna",
        "GGIO1$MX$$q",
    ] {
        assert!(Point::from_mms("SyntheticLD0", name).is_none());
    }
    for fc in ["ST", "MX", "CF", "DC", "SP", "EX"] {
        assert!(Point::from_mms("SyntheticLD0", &format!("GGIO1${fc}$Values$mag")).is_some());
    }
    assert_eq!(
        [0, 1, 2, 3].map(quality_label),
        ["Good", "Reserved", "Invalid", "Questionable"]
    );
    assert_eq!(quality_label(0x1002), "Invalid");
}

#[test]
fn shared_session_polls_reads_exports_and_reconnects() {
    let (mut fixture, port) = start();
    let dir = tempfile::tempdir().unwrap();
    let s = Session::open(dir.path().to_owned()).unwrap();
    send(&s, Command::Save(profile(port))).unwrap();
    let p = s.snapshot().profiles.remove(0);
    s.submit_mcp(Command::Connect(p.id.clone()))
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap();
    let first = s.snapshot();
    assert!(first.connected && !first.polling);
    assert_eq!(first.active.as_ref(), Some(&p.id));
    assert!(send(&s, Command::Connect(p.id.clone())).is_err());
    assert!(send(&s, Command::Save(p.clone())).is_err());
    assert!(send(&s, Command::Delete(p.id.clone())).is_err());
    let Reply::Page { names, .. } = send(
        &s,
        Command::Browse {
            domain: None,
            after: None,
        },
    )
    .unwrap() else {
        panic!()
    };
    assert!(names.contains(&"SyntheticLD0".to_owned()));
    let count = read(&s, point("count"));
    assert_eq!(count.value, "-9007199254740993");
    assert_eq!(count.quality, Some(0));
    assert_eq!(count.timestamp.as_deref(), Some("2023-11-14T22:13:20.5Z"));
    assert_eq!(count.timestamp_raw.unwrap()[7], 0x8a);
    assert!(count.observed.ends_with('Z'));
    let nested = read(&s, point("nested.f"));
    assert_eq!(nested.value, "12.5");
    assert_eq!(nested.timestamp, count.timestamp);
    assert_eq!(nested.quality, Some(0));
    let missing = read(
        &s,
        Point {
            reference: "SyntheticLD0/GGIO1.State.stVal".into(),
            fc: "ST".into(),
        },
    );
    assert_eq!(missing.value, "false");
    assert!(
        missing.quality_error.is_some()
            && missing.timestamp_error.is_some()
            && missing.error.is_none()
    );
    assert!(read(&s, point("missing")).error.is_some());
    assert!(
        send(
            &s,
            Command::Read(Point {
                reference: "SyntheticLD0/CSWI1.Pos.SBO".into(),
                fc: "CO".into()
            })
        )
        .is_err()
    );
    assert!(send(&s, Command::Poll(true)).is_err());
    send(&s, Command::WatchAdd(point("mag"))).unwrap();
    send(&s, Command::Poll(true)).unwrap();
    until(|| s.snapshot().watches[0].latest.is_some());
    fixture.update(31.5);
    until(|| {
        s.snapshot().watches[0]
            .latest
            .as_ref()
            .is_some_and(|s| s.value == "31.5")
    });
    let mut history = s.samples();
    let mut text = history[0].clone();
    text.kind = "String".into();
    text.value = "=SUM(1,2)\nline 2".into();
    history.push(text);
    let csv = dir.path().join("history.csv");
    export_csv(&csv, &history).unwrap();
    let records = csv::Reader::from_path(&csv)
        .unwrap()
        .records()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(&records[0][5], "-9007199254740993");
    assert_eq!(&records[0][8], "6553f1008000008a");
    assert_eq!(&records.last().unwrap()[5], "'=SUM(1,2)\nline 2");
    assert!(s.snapshot().polling);
    send(&s, Command::Poll(false)).unwrap();
    let count = s.samples().len();
    thread::sleep(Duration::from_millis(200));
    assert_eq!(s.samples().len(), count);
    send(&s, Command::Disconnect).unwrap();
    let stale = s.snapshot();
    assert!(stale.generation > first.generation && !stale.connected && stale.active.is_none());
    assert!(stale.watches[0].latest.is_some());
    drop(s);
    let s = Session::open(dir.path().to_owned()).unwrap();
    assert_eq!(s.snapshot().profiles[0].points, vec![point("mag")]);
    send(&s, Command::Connect(p.id)).unwrap();
    assert!(s.snapshot().watches[0].latest.is_none());
    send(&s, Command::WatchRemove(point("mag"))).unwrap();
    assert!(s.snapshot().watches.is_empty());
    drop(fixture);
    until(|| !s.snapshot().connected);
    assert!(!s.snapshot().polling);
}

#[test]
fn disconnect_cancels_pending_association() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let s = Session::open(dir.path().to_owned()).unwrap();
    send(
        &s,
        Command::Save(profile(listener.local_addr().unwrap().port())),
    )
    .unwrap();
    let id = s.snapshot().profiles[0].id.clone();
    let queued = s.submit(Command::Connect(id.clone()));
    send(&s, Command::Disconnect).unwrap();
    assert!(queued.recv_timeout(WAIT).unwrap().is_err());
    let pending = s.submit(Command::Connect(id));
    until(|| s.snapshot().active.is_some());
    send(&s, Command::Disconnect).unwrap();
    assert!(pending.recv_timeout(WAIT).unwrap().is_err());
    assert!(!s.snapshot().connected && s.snapshot().active.is_none());
}

#[test]
fn lab_runs_independently_of_mms_polling() {
    let (_fixture, port) = start();
    let dir = tempfile::tempdir().unwrap();
    let s = Session::open(dir.path().to_owned()).unwrap();
    let mut p = profile(port);
    p.points.push(point("mag"));
    send(&s, Command::Save(p)).unwrap();
    let id = s.snapshot().profiles.remove(0).id;
    send(&s, Command::Connect(id)).unwrap();
    send(&s, Command::Poll(true)).unwrap();
    let monitor = s.goose();
    monitor
        .submit(engine::goose::Command::Lab)
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap();
    until(|| monitor.snapshot().streams.len() == 3 && !s.samples().is_empty());
    assert_eq!(s.samples()[0].value, "12.25");
    let frames = monitor.snapshot().stats.frames;
    send(&s, Command::Disconnect).unwrap();
    until(|| monitor.snapshot().stats.frames > frames);
    assert!(monitor.snapshot().running);
}
