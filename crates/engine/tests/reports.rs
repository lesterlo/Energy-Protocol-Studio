use engine::{Command, Point, Profile, Reply, Session};
use iec61850::Fixture;
use std::{net::TcpListener, time::Duration};

const WAIT: Duration = Duration::from_secs(4);
const LIVE: &str = "SyntheticLD0/GGIO1.RP.Events01";
const BUFFERED: &str = "SyntheticLD0/GGIO1.BR.Buffered01";

fn send(s: &Session, command: Command) -> Result<Reply, String> {
    s.submit(command).recv_timeout(WAIT).unwrap()
}

fn mag() -> Point {
    Point {
        reference: "SyntheticLD0/GGIO1.Values.mag".into(),
        fc: "MX".into(),
    }
}

fn setup(optional: bool) -> (tempfile::TempDir, Fixture, Session) {
    let dir = tempfile::tempdir().unwrap();
    let s = Session::open(dir.path().to_owned()).unwrap();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let fixture = if optional {
        Fixture::start(port)
    } else {
        Fixture::without_optional_attributes(port)
    }
    .unwrap();
    send(
        &s,
        Command::Save(Profile {
            name: "Reports".into(),
            host: "127.0.0.1".into(),
            port,
            request_ms: 300,
            poll_ms: 100,
            points: vec![mag()],
            ..Default::default()
        }),
    )
    .unwrap();
    send(&s, Command::Connect(s.snapshot().profiles[0].id.clone())).unwrap();
    (dir, fixture, s)
}

fn writes(fixture: &Fixture) -> Vec<String> {
    fixture
        .access()
        .into_iter()
        .filter(|s| s.starts_with("write "))
        .collect()
}

#[test]
fn live_inspection_only() {
    for optional in [true, false] {
        let (_dir, mut fixture, s) = setup(optional);
        assert!(send(&s, Command::ReportInspect(LIVE.into())).is_err());
        send(&s, Command::ReportDiscover).unwrap();
        assert_eq!(s.reports().blocks, [BUFFERED, LIVE]);
        for reference in [LIVE, BUFFERED, LIVE] {
            send(&s, Command::ReportInspect(reference.into())).unwrap();
            let block = s.reports().inspected.unwrap();
            assert_eq!(block.unavailable.is_none(), optional);
            assert_eq!(block.owner.is_some(), optional);
            assert_eq!(block.resv_tms.is_some(), optional && reference == BUFFERED);
            assert_eq!(block.members.len(), 2);
        }
        fixture.access_policy("read", 0);
        assert!(send(&s, Command::ReportInspect(LIVE.into())).is_err());
        assert!(s.reports().inspected.is_none());
        assert!(
            matches!(send(&s, Command::Read(mag())),Ok(Reply::Sample(sample)) if sample.error.is_none())
        );
        send(&s, Command::Disconnect).unwrap();
        assert!(s.reports().blocks.is_empty());
        assert!(writes(&fixture).is_empty());
    }
}

fn consent(s: &Session, reference: &str) -> Command {
    send(s, Command::ReportInspect(reference.into())).unwrap();
    Command::ReportStart {
        reference: reference.into(),
        inspection_id: s.reports().inspection_id,
    }
}

fn until(done: impl Fn() -> bool) {
    let start = std::time::Instant::now();
    while !done() {
        assert!(start.elapsed() < WAIT, "report timeout");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn cycle(reference: &str) -> Vec<String> {
    let (name, resv) = if reference == LIVE {
        ("Events01", "Resv")
    } else {
        ("Buffered01", "ResvTms")
    };
    [resv, "RptEna", "RptEna", resv]
        .into_iter()
        .map(|field| format!("write {name}.{field}"))
        .collect()
}

#[test]
fn switch_both_directions_during_polling_and_goose() {
    let (dir, mut fixture, s) = setup(true);
    send(&s, Command::ReportDiscover).unwrap();
    send(&s, Command::Poll(true)).unwrap();
    s.goose()
        .submit(engine::goose::Command::Lab)
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap();
    let mut expected = vec![];
    for (i, target) in [LIVE, BUFFERED, LIVE].into_iter().enumerate() {
        let value = 113 + i;
        let start = consent(&s, target);
        assert!(
            s.submit_mcp(start.clone())
                .recv_timeout(WAIT)
                .unwrap()
                .is_err()
        );
        if target == BUFFERED {
            fixture.update(value as f32);
            std::thread::sleep(Duration::from_millis(120));
        }
        let started = s.submit(start.clone());
        assert!(
            s.submit_mcp(Command::Disconnect)
                .recv_timeout(WAIT)
                .unwrap()
                .is_err()
        );
        started.recv_timeout(WAIT).unwrap().unwrap();
        assert_eq!(s.reports().active.as_deref(), Some(target));
        assert!(send(&s, start.clone()).is_err());
        for cmd in [
            Command::ReportStop,
            Command::Disconnect,
            Command::Connect("other".into()),
        ] {
            assert!(s.submit_mcp(cmd).recv_timeout(WAIT).unwrap().is_err());
        }
        let samples = s.samples().len();
        let frames = s.goose().snapshot().stats.frames;
        if target == LIVE {
            fixture.update(value as f32);
        }
        until(|| {
            s.report_events()
                .iter()
                .any(|e| e.reference == target && e.members[0].value == value.to_string())
        });
        let event = s.report_events().pop().unwrap();
        assert!(event.sequence.is_some() && event.timestamp_ms.is_some());
        assert_eq!(event.members.len(), 1);
        assert_eq!(
            event.members[0].name.as_deref(),
            Some("SyntheticLD0/GGIO1.Values.mag[MX]")
        );
        assert_eq!(event.members[0].reason.as_deref(), Some("Data change"));
        assert_eq!(event.entry_id.is_some(), target == BUFFERED);
        assert_eq!(event.overflow.is_some(), target == BUFFERED);
        until(|| s.samples().len() > samples && s.goose().snapshot().stats.frames > frames);
        send(&s, Command::ReportStop).unwrap();
        assert!(send(&s, start).is_err());
        expected.extend(cycle(target));
        assert_eq!(writes(&fixture), expected);
        assert_eq!(s.reports().state, "Stopped");
        assert!(s.reports().warning.is_none());
    }
    let mut events = s.report_events();
    events[0].members[0].value = "=1+1".into();
    events[0].rpt_id = " @bad".into();
    let path = dir.path().join("events.csv");
    engine::reports::export_csv(&path, &events).unwrap();
    let csv = std::fs::read_to_string(path).unwrap();
    assert!(csv.contains("'=1+1") && csv.contains("' @bad"));
}

#[test]
fn stale_busy_denied_and_partial_enable() {
    let (_dir, mut fixture, s) = setup(true);
    let port = s.snapshot().profiles[0].port;
    let mut other = iec61850::Client::connect("127.0.0.1", port, WAIT, WAIT).unwrap();
    send(&s, Command::ReportDiscover).unwrap();
    let stale = consent(&s, LIVE);
    let start = consent(&s, LIVE);
    assert!(send(&s, stale).is_err());
    assert!(writes(&fixture).is_empty());
    let block = other.inspect_block(LIVE).unwrap();
    let mut wrong = block.clone();
    wrong.conf_rev += 1;
    assert!(other.start_reporting(&wrong).is_err());
    assert!(writes(&fixture).is_empty());
    other.start_reporting(&block).unwrap();
    assert!(send(&s, start).is_err());
    assert!(send(&s, consent(&s, LIVE)).is_err());
    other.stop_reporting().unwrap();
    let mut expected = cycle(LIVE);
    assert_eq!(writes(&fixture), expected);
    fixture.access_policy("ResvTms", 0);
    assert!(send(&s, consent(&s, BUFFERED)).is_err());
    expected.push("write Buffered01.ResvTms".into());
    assert_eq!(writes(&fixture), expected);
    fixture.access_policy("RptEna", 0);
    assert!(send(&s, consent(&s, LIVE)).is_err());
    assert!(s.reports().warning.is_none());
    expected.extend([
        "write Events01.Resv".to_string(),
        "write Events01.RptEna".into(),
        "write Events01.Resv".into(),
    ]);
    assert_eq!(writes(&fixture), expected);
    fixture.access_policy("", 0);
    assert!(other.inspect_block(LIVE).unwrap().unavailable.is_none());
}

#[test]
fn disconnect_quit_and_reopen_without_restart() {
    let (dir, fixture, s) = setup(true);
    send(&s, Command::ReportDiscover).unwrap();
    let old = consent(&s, LIVE);
    send(&s, old.clone()).unwrap();
    send(&s, Command::Disconnect).unwrap();
    assert_eq!(writes(&fixture), cycle(LIVE));
    assert!(s.reports().warning.is_none());
    let profile = s.snapshot().profiles[0].id.clone();
    send(&s, Command::Connect(profile.clone())).unwrap();
    assert!(send(&s, old).is_err());
    send(&s, Command::ReportDiscover).unwrap();
    send(&s, consent(&s, BUFFERED)).unwrap();
    drop(s);
    let expected = [cycle(LIVE), cycle(BUFFERED)].concat();
    assert_eq!(writes(&fixture), expected);
    let s = Session::open(dir.path().to_owned()).unwrap();
    send(&s, Command::Connect(profile)).unwrap();
    assert!(s.reports().active.is_none());
    assert!(s.report_events().is_empty());
    assert_eq!(writes(&fixture), expected);
}

#[test]
fn disable_denial_never_releases_or_retries_on_reconnect() {
    let (_dir, mut fixture, s) = setup(true);
    send(&s, Command::ReportDiscover).unwrap();
    send(&s, consent(&s, LIVE)).unwrap();
    fixture.access_policy("RptEna", 0);
    assert!(send(&s, Command::ReportStop).is_err());
    assert!(s.reports().warning.unwrap().contains("uncertain"));
    assert_eq!(writes(&fixture), cycle(LIVE)[..3]);
    send(&s, Command::Disconnect).unwrap();
    fixture.access_policy("", 0);
    std::thread::sleep(Duration::from_millis(100));
    let before = fixture.access().len();
    let original = s.snapshot().profiles[0].clone();
    send(
        &s,
        Command::Save(Profile {
            name: "Second profile".into(),
            id: String::new(),
            ..original.clone()
        }),
    )
    .unwrap();
    let second = s
        .snapshot()
        .profiles
        .into_iter()
        .find(|p| p.id != original.id)
        .unwrap();
    send(&s, Command::Connect(second.id)).unwrap();
    assert!(s.reports().warning.is_none());
    send(&s, Command::Disconnect).unwrap();
    assert_eq!(fixture.access().len(), before);
    fixture.access_policy("read", 0);
    send(&s, Command::Connect(original.id)).unwrap();
    assert!(s.reports().warning.is_some());
    assert!(fixture.access().len() > before);
    fixture.access_policy("", 0);
    send(&s, Command::ReportDiscover).unwrap();
    send(&s, Command::ReportInspect(LIVE.into())).unwrap();
    assert!(s.reports().warning.is_none());
    assert_eq!(writes(&fixture), cycle(LIVE)[..3]);
}

#[test]
fn lost_association_retains_history_and_only_rechecks() {
    let (_dir, mut fixture, s) = setup(true);
    send(&s, Command::ReportDiscover).unwrap();
    send(&s, consent(&s, BUFFERED)).unwrap();
    fixture.update(123.0);
    // The BRCB can deliver a buffered startup event before this update.
    until(|| {
        s.report_events().iter().any(|event| {
            event.reference == BUFFERED
                && event
                    .members
                    .iter()
                    .any(|m| m.index == 0 && m.value == "123")
        })
    });
    let history = || serde_json::to_value(s.report_events()).unwrap();
    let expected = history();
    let profile = s.snapshot().profiles[0].clone();
    drop(fixture);
    until(|| !s.snapshot().connected);
    assert!(s.reports().warning.is_some());
    assert_eq!(s.reports().state, "Disconnected");
    assert_eq!(history(), expected);
    let mut replacement = Fixture::start(profile.port).unwrap();
    send(&s, Command::Connect(profile.id)).unwrap();
    replacement.update(55.5);
    assert!(s.reports().warning.is_none());
    assert!(s.reports().active.is_none());
    assert_eq!(history(), expected);
    assert!(writes(&replacement).is_empty());
}

#[test]
fn enable_timeout_is_uncertain_and_bounded() {
    let (_dir, mut fixture, s) = setup(true);
    send(&s, Command::ReportDiscover).unwrap();
    fixture.access_policy("", 900);
    let now = std::time::Instant::now();
    assert!(send(&s, consent(&s, LIVE)).is_err());
    assert!(now.elapsed() < Duration::from_secs(2));
    assert!(s.reports().warning.is_some());
    assert!(s.reports().active.is_none());
    assert_eq!(writes(&fixture), cycle(LIVE)[..2]);
}
