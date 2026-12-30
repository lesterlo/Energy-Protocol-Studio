use super::*;
use crate::{Workbench, icon, navigation::Protocol};
use eframe::App;
use egui::{Context, Event, FullOutput, Modifiers, Pos2, RawInput, Rect, Shape, vec2};
use engine::snmp::{SecurityLevel, VarBind};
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
        }
    }
}
