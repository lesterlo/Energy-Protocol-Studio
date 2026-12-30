use super::*;
use crate::{Workbench, icon, navigation::Protocol};
use eframe::App;
use egui::{Context, Event, FullOutput, Modifiers, Pos2, RawInput, Rect, Shape, vec2};
use engine::snmp::{
    SecurityLevel, VarBind,
    listener::{Notice, Reply},
};
use std::{path::PathBuf, time::Instant};

fn load(view: &mut View, path: PathBuf) {
    view.browser.load(vec![path]);
    let start = Instant::now();
    while view.browser.loading() {
        view.refresh();
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "MIB load timed out"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn example() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/EXAMPLE-METER-MIB.mib")
}

#[test]
fn missing_import_preserves_previous_catalog() {
    let mut view = View::default();
    load(&mut view, example());
    let before = view.browser.catalog.resolve("meterVoltage.0").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("missing-import.mib");
    std::fs::write(
        &file,
        "TEST-MIB DEFINITIONS ::= BEGIN
IMPORTS measurements FROM ABSENT-MIB;
testValue OBJECT IDENTIFIER ::= { measurements 12 }
END",
    )
    .unwrap();
    view.request.sequence = Some(0);
    load(&mut view, file);
    assert!(
        view.browser
            .error
            .as_deref()
            .unwrap()
            .contains("ABSENT-MIB")
    );
    assert_eq!(view.browser.catalog.resolve("meterVoltage.0"), Ok(before));
    assert_eq!(view.request.sequence, Some(0));
    load(&mut view, example());
    assert!(view.browser.error.is_none());
    assert_eq!(view.request.sequence, None);
}

fn find(output: &FullOutput, label: &str) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t)
                if t.galley.text() == label
                    && s.clip_rect.contains(t.visual_bounding_rect().center()) =>
            {
                Some(t.visual_bounding_rect())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("Missing visible {label}"))
}

fn click(rect: Rect) -> Vec<Event> {
    let pos = rect.center();
    let event = |pressed| Event::PointerButton {
        pressed,
        pos,
        button: egui::PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    vec![Event::PointerMoved(pos), event(true), event(false)]
}

#[test]
fn desktop_layout_navigation_masking_and_decoded_values() {
    for dark in [true, false] {
        for size in [vec2(1360., 850.), vec2(960., 620.)] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().to_owned();
            let ctx = Context::default();
            let creation = eframe::CreationContext::_new_kittest(ctx.clone());
            let mut app = Workbench::new(
                &creation,
                engine::Session::open(path.clone()).unwrap(),
                path,
            );
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            app.colors = Palette::new(dark);
            app.colors.apply(&ctx, dark);
            let config = &mut app.snmp.connection.config;
            config.community = "example-mask".into();
            config.auth_password = "example-mask".into();
            config.priv_password = "example-mask".into();
            let run = |app: &mut Workbench, events| {
                let input = RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                };
                let mut out =
                    ctx.run_ui(input, |ui| app.ui(ui, &mut eframe::Frame::_new_kittest()));
                out.textures_delta.clear();
                for shape in &out.shapes {
                    if let Shape::Text(text) = &shape.shape {
                        assert!(!text.galley.text().contains("example-mask"));
                    }
                }
                out
            };
            let press = |app: &mut Workbench, label: &str| {
                let frame = run(app, vec![]);
                let rect = find(&frame, label);
                assert!(
                    screen.contains_rect(rect),
                    "{label} outside {size:?} at {rect:?}"
                );
                run(app, click(rect));
                run(app, vec![])
            };
            run(&mut app, vec![]);
            let empty = press(&mut app, icon::PULSE);
            assert!(app.rail.selected == Protocol::Snmp);
            find(&empty, "Load MIBs");
            find(&empty, "Community");
            assert!(find(&empty, "Read only").right() > size.x - 40.);
            let sized = run(&mut app, vec![]);
            let agent = find(&sized, "127.0.0.1");
            let field = sized
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Rect(r) if r.rect.contains(agent.center()) && r.rect.height() < 35. => {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .unwrap();
            let min_width = if size.x > 1100. { 190. } else { 140. };
            assert!(
                field.width() >= min_width,
                "Agent field too short at {size:?}: {field:?}"
            );
            press(&mut app, "SNMPv3");
            for (level, label) in [
                (SecurityLevel::NoAuthNoPriv, "noAuthNoPriv"),
                (SecurityLevel::AuthNoPriv, "authNoPriv"),
                (SecurityLevel::AuthPriv, "authPriv"),
            ] {
                app.snmp.connection.config.level = level;
                let out = run(&mut app, vec![]);
                find(&out, label);
                if level != SecurityLevel::NoAuthNoPriv {
                    find(&out, "Auth password");
                }
                if level == SecurityLevel::AuthPriv {
                    find(&out, "Priv password");
                    find(&out, "Connect");
                    app.snmp.session.ready = true;
                    let connected = run(&mut app, vec![]);
                    find(&connected, "Test agent");
                    find(&connected, "Disconnect");
                    app.snmp.session.disconnect();
                }
            }
            press(&mut app, "SNMPv2c");
            load(&mut app.snmp, example());
            run(&mut app, vec![]);
            let selected = press(&mut app, "meterVoltage (1)");
            find(&selected, "SCALAR INSTANCE");
            for label in [
                "Module",
                "Object OID",
                "Request OID",
                "1.3.6.1.4.1.32473.1.1.1",
                "1.3.6.1.4.1.32473.1.1.1.0",
            ] {
                assert!(
                    screen.contains_rect(find(&selected, label)),
                    "{label} outside {size:?}"
                );
            }
            find(&selected, "Read");
            let watch = press(&mut app, "Add to watch");
            find(&watch, "Watch list");
            find(&watch, "Read once");
            let w = &mut app.snmp.session.watches[0];
            let oid = w.oid.clone();
            assert_eq!(oid.to_string(), "1.3.6.1.4.1.32473.1.1.1.0");
            w.latest = Some(Value::Gauge32(2305));
            w.error = Some("Timeout".into());
            let stale = run(&mut app, vec![]);
            find(&stale, "Stale");
            find(&stale, "230.5 V");
            app.snmp.session.watches.clear();
            run(&mut app, vec![]);
            assert!(app.snmp.watch.selection.is_none());
            app.snmp.browser = Browser::default();
            app.snmp.request.sequence = Some(app.snmp.session.sequence);
            let uptime = "1.3.6.1.2.1.1.3.0";
            app.snmp.session.results = vec![VarBind::new(
                app.snmp.browser.catalog.resolve(uptime).unwrap(),
                Value::TimeTicks(2849),
            )];
            let result = press(&mut app, "Requests");
            find(&result, "1 object   ·   —   ·   — UTC");
            find(&result, "TimeTicks");
            find(&result, "TimeTicks    /    Raw value   2849 (1/100 s)");
            let numeric_labels = result
                .shapes
                .iter()
                .filter(|shape| matches!(&shape.shape,Shape::Text(t) if t.galley.text()==uptime))
                .count();
            // Input, table, and one numeric label in the inspector.
            assert_eq!(numeric_labels, 3);
            load(&mut app.snmp, example());
            for op in ["GET", "GETNEXT", "GETBULK", "WALK", "BULKWALK"] {
                let out = press(&mut app, op);
                find(&out, "Run");
                if op.contains("BULK") {
                    find(&out, "MAX REPETITIONS");
                }
                if op.ends_with("WALK") {
                    find(&out, "ROW LIMIT");
                }
                if op == "GETBULK" {
                    find(&out, "NON-REPEATERS");
                }
            }
            let binding = VarBind::new(oid, Value::Gauge32(2305));
            app.snmp.request.sequence = Some(app.snmp.session.sequence);
            app.snmp.session.results = vec![binding.clone(); 10_000];
            let out = run(&mut app, vec![]);
            find(&out, "230.5 V");
            assert!(out.shapes.len() < 2_000);
            press(&mut app, "GET");
            assert!(app.snmp.request.sequence.is_none());
            let session = &mut app.snmp.session;
            session.results.clear();
            app.snmp.request.sequence = Some(session.sequence);
            let failure = "SNMPv3 report • Unknown username. Check the username.";
            session.error = Some(failure.into());
            app.snmp.request.completed(session);
            session.error = Some("Timeout".into());
            run(&mut app, vec![]);
            let failed = run(&mut app, vec![]);
            find(&failed, "Request failed");
            find(&failed, failure);
            find(&failed, "Timeout");
            app.snmp.session.error = None;
            app.snmp.session.traffic.push_back(engine::snmp::Frame {
                id: 1,
                time: "2026-01-01T14:08:32.120Z".into(),
                tx: false,
                received: true,
                bytes: 154,
                operation: Operation::Get,
                status: "Response".into(),
                latency: Some(Duration::from_millis(24)),
                bindings: vec![binding],
            });
            let out = press(&mut app, "Traffic");
            find(&out, "RX");
            find(&out, "1 entry");
            find(&out, "1 BINDING");
            find(&out, "14:08:32.120");
            find(&out, "230.5 V");
            press(&mut app, "Clear log");
            assert!(app.snmp.session.traffic.is_empty());
            app.snmp.receiver.settings.config.auth_password = "example-mask".into();
            app.snmp.receiver.settings.config.priv_password = "example-mask".into();
            let settings = press(&mut app, "Alarms");
            find(&settings, "Source IP");
            find(&settings, "Context");
            find(&settings, "Start listener");
            let receiver = &mut app.snmp.receiver;
            receiver.view.alarms.receive(alarm("A", 1, false));
            let shown = run(&mut app, vec![]);
            find(&shown, "1 unacknowledged");
            find(&shown, "1.3.6.1.4.1.32473.1.0.1");
            assert!(
                shown
                    .shapes
                    .iter()
                    .filter(|s| matches!(&s.shape,Shape::Text(t) if t.galley.text() == "1"))
                    .count()
                    >= 3
            );
            let detail_x = find(&shown, "Local acknowledgment records review only. The condition stays active until cleared.").left();
            let heading_x = shown
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(t) if t.galley.text() == "Voltage high" => {
                        Some(t.visual_bounding_rect().left())
                    }
                    _ => None,
                })
                .next_back()
                .unwrap();
            assert!(
                (heading_x - detail_x).abs() < 6.,
                "Heading at {heading_x}, details at {detail_x}"
            );
            let expanded = press(&mut app, icon::LIST);
            assert!(screen.contains_rect(find(&expanded, &format!("{}    SNMP", icon::PULSE))));
            press(&mut app, &format!("{}    SNMP", icon::PULSE));
            app.snmp.receiver.view.alarms.receive(alarm("B", 1, false));
            let ack = press(&mut app, "Acknowledge");
            find(&ack, "1 unacknowledged");
            assert!(app.snmp.receiver.view.alarms.active()[1].acknowledged);
            let mut retry = alarm("A", 1, false);
            retry.reply = Reply::Trap;
            app.snmp.receiver.view.alarms.receive(retry);
            let events = press(&mut app, "View history");
            assert_eq!(app.snmp.receiver.view.record_id, Some(3));
            find(&events, "Duplicate");
            find(&events, "Trap    /    No response required");
            app.snmp.receiver.view.alarms.receive(alarm("A", 2, true));
            run(&mut app, vec![]);
            assert_eq!(app.snmp.receiver.view.record_id, Some(3));
            press(&mut app, "Active");
            assert_eq!(app.snmp.receiver.view.active_id, Some(2));
            assert_eq!(app.snmp.unacknowledged(), 1);
            app.snmp.receiver.service.error = Some("Example error ".repeat(20));
            app.snmp.connection.config.host = "a".repeat(255);
            app.snmp.session.ready = true;
            let out = run(&mut app, vec![]);
            assert!(screen.contains_rect(find(&out, "Read only")));
        }
    }
}

fn alarm(id: &str, seq: u32, clear: bool) -> Notice {
    let oid = Oid::new([1, 3, 6, 1, 4, 1, 32473, 1, 0, 1]);
    let mut bindings = vec![
        VarBind::new(Oid::new([1, 3, 6, 1, 2, 1, 1, 3, 0]), Value::TimeTicks(20)),
        VarBind::new(
            Oid::new([1, 3, 6, 1, 6, 3, 1, 1, 4, 1, 0]),
            Value::ObjectIdentifier(oid.clone()),
        ),
    ];
    for (i, value) in [
        Value::Integer(1001),
        Value::from(id),
        Value::from("input-A"),
        Value::Integer(1),
        Value::Integer(if clear { 2 } else { 1 }),
        Value::Gauge32(seq),
        Value::from(&[7, 234, 12, 30, 14, 8, 31, 5, b'+', 0, 0][..]),
        Value::from("Voltage high"),
    ]
    .into_iter()
    .enumerate()
    {
        bindings.push(VarBind::new(
            Oid::new([1, 3, 6, 1, 4, 1, 32473, 1, 3, i as u32 + 1, 0]),
            value,
        ));
    }
    Notice {
        oid,
        bindings,
        time: "2026-12-30T14:08:32Z".into(),
        source: "127.0.0.1:1161".parse().unwrap(),
        version: Version::V3,
        level: Some(SecurityLevel::AuthPriv),
        reply: Reply::Sent,
        bytes: 256,
    }
}

#[test]
fn background_listener_consent_and_rebind_keep_sessions_independent() {
    use std::net::UdpSocket;
    let mut view = View::default();
    let dir = tempfile::tempdir().unwrap();
    let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
    let free = || {
        UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
    };
    let receiver = &mut view.receiver;
    receiver.settings.config.version = Version::V2c;
    receiver.bind = "192.0.2.1".into();
    receiver.consent = Some(receiver.endpoint().unwrap());
    receiver.settings.port = "1163".into();
    assert!(receiver.start(dir.path()).unwrap_err().contains("Confirm"));
    let endpoint = free();
    receiver.bind = "127.0.0.1".into();
    receiver.settings.port = endpoint.port().to_string();
    receiver.start(dir.path()).unwrap();
    let wait = |view: &mut View, done: fn(&receiver::Receiver) -> bool| {
        let start = Instant::now();
        while !done(&view.receiver) {
            view.refresh();
            assert!(start.elapsed() < Duration::from_secs(4), "Listener timeout");
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    wait(&mut view, |r| r.service.ready);
    assert!(view.tab == Tab::Browser && view.active() && !view.manager_active());
    // Synthetic SNMPv2c coldStart Trap, with only the two mandatory bindings.
    let trap = b"\x30\x40\x02\x01\x01\x04\x06public\xa7\x33\x02\x01\x01\x02\x01\x00\x02\x01\x00\x30\x28\
        \x30\x0d\x06\x08\x2b\x06\x01\x02\x01\x01\x03\x00\x43\x01\x00\
        \x30\x17\x06\x0a\x2b\x06\x01\x06\x03\x01\x01\x04\x01\x00\x06\x09\x2b\x06\x01\x06\x03\x01\x01\x05\x01";
    sender.send_to(trap, endpoint).unwrap();
    wait(&mut view, |r| !r.view.alarms.history().is_empty());
    assert_eq!(
        view.receiver.view.alarms.history()[0].notice.reply,
        Reply::Trap
    );
    view.receiver.view.alarms.receive(alarm("A", 1, false));
    view.receiver.service.stop();
    view.refresh();
    assert!(view.receiver.view.interrupted);
    view.receiver.start(dir.path()).unwrap();
    wait(&mut view, |r| r.service.ready);
    assert!(view.receiver.view.interrupted);
    assert_eq!(view.unacknowledged(), 1);
    view.receiver.service.stop();
    view.refresh();
    view.receiver.settings.port = sender.local_addr().unwrap().port().to_string();
    view.receiver.settings.config.host = "127.0.0.2".into();
    view.receiver.start(dir.path()).unwrap();
    wait(&mut view, |r| !r.service.active());
    assert!(view.receiver.service.error.is_some());
    assert_eq!(view.unacknowledged(), 1);
    view.receiver.settings.port = free().port().to_string();
    view.receiver.start(dir.path()).unwrap();
    wait(&mut view, |r| r.service.ready);
    assert!(view.receiver.view.alarms.history().is_empty());
    assert_eq!(view.unacknowledged(), 0);
}

#[test]
fn listener_uses_loaded_mib_for_quality_alarms_and_history_only_tests() {
    use std::net::UdpSocket;
    let mut view = View::default();
    let dir = tempfile::tempdir().unwrap();
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../engine/src/snmp/alarms/quality.mib");
    load(&mut view, path);
    assert_eq!(view.browser.error, None);
    let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    view.receiver.settings.config.version = Version::V2c;
    view.receiver.settings.port = address.port().to_string();
    view.receiver.bind = "127.0.0.1".into();
    view.receiver.start(dir.path()).unwrap();
    let wait = |view: &mut View, received: u64| {
        let start = Instant::now();
        while !view.receiver.service.ready || view.receiver.view.alarms.counters.received < received
        {
            view.refresh();
            assert!(start.elapsed() < Duration::from_secs(4), "Listener timeout");
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    wait(&mut view, 0);
    let ctx = Context::default();
    let show = |view: &mut View| {
        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            view.receiver
                .panel(ui, Palette::new(false), &view.browser.catalog)
        });
        output.textures_delta.clear();
        output
    };
    // Synthetic labTest Trap with labRevision.0.
    let test = b"\x30\x58\x02\x01\x01\x04\x06public\xa7\x4b\x02\x01\x01\x02\x01\x00\x02\x01\x00\x30\x40\
        \x30\x0d\x06\x08\x2b\x06\x01\x02\x01\x01\x03\x00\x43\x01\x01\
        \x30\x19\x06\x0a\x2b\x06\x01\x06\x03\x01\x01\x04\x01\x00\x06\x0b\x2b\x06\x01\x04\x01\x81\xfd\x59\x2a\x00\x17\
        \x30\x14\x06\x0c\x2b\x06\x01\x04\x01\x81\xfd\x59\x2a\x05\x15\x00\x04\x04f0ab";
    sender.send_to(test, address).unwrap();
    wait(&mut view, 1);
    assert_eq!(view.unacknowledged(), 0);
    view.receiver.view.history = true;
    show(&mut view);
    find(&show(&mut view), "Test notification. No alarm raised.");

    // labQualityChange Trap with labState.0 = unavailable(7).
    let quality = |ticks, state| {
        let start = b"\x30\x6b\x02\x01\x01\x04\x06public\xa7\x5e\x02\x01\x02\x02\x01\x00\x02\x01\x00\x30\x53\
        \x30\x0d\x06\x08\x2b\x06\x01\x02\x01\x01\x03\x00\x43\x01";
        let fields = b"\x30\x19\x06\x0a\x2b\x06\x01\x06\x03\x01\x01\x04\x01\x00\x06\x0b\x2b\x06\x01\x04\x01\x81\xfd\x59\x2a\x00\x11\
        \x30\x14\x06\x0c\x2b\x06\x01\x04\x01\x81\xfd\x59\x2a\x05\x15\x00\x04\x04f0ab\
        \x30\x11\x06\x0c\x2b\x06\x01\x04\x01\x81\xfd\x59\x2a\x05\x21\x00\x02\x01";
        [start.as_slice(), &[ticks], fields, &[state]].concat()
    };
    sender.send_to(&quality(20, 7), address).unwrap();
    wait(&mut view, 2);
    assert_eq!(view.unacknowledged(), 1);
    view.receiver.view.history = false;
    show(&mut view);
    let raised = show(&mut view);
    find(&raised, "Data unavailable");
    find(
        &raised,
        "Local occurrence   2    ·    Agent uptime   20 (1/100 s)",
    );
    find(&raised, "Acknowledge");
    // Advance uptime and report fresh(9).
    sender.send_to(&quality(21, 9), address).unwrap();
    wait(&mut view, 3);
    assert!(view.receiver.view.alarms.active().is_empty());
    view.receiver.view.history = true;
    view.receiver.view.record_id = None;
    show(&mut view);
    find(
        &show(&mut view),
        "Cleared    /    Data quality    /    Data fresh",
    );
    view.receiver.service.stop();
}
