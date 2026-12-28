use super::*;
use crate::{Workbench, icon, navigation::Protocol};
use eframe::App;
use egui::{Context, Event, FullOutput, Key, Modifiers, Pos2, RawInput, Rect, Shape, vec2};
use engine::profinet::{Layout, Mapping, Quality, write_lab_pcap};
use std::time::{Duration, Instant};

fn find(output: &FullOutput, text: &str) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Text(t)
                if t.galley.text() == text
                    && shape.clip_rect.contains(t.visual_bounding_rect().center()) =>
            {
                Some(t.visual_bounding_rect())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("Missing visible {text}"))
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

fn key(key: Key) -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
        .into()
}

fn wait(view: &mut View, ready: impl Fn(&Snapshot) -> bool) {
    let start = Instant::now();
    loop {
        view.refresh();
        if view.pending.is_none() && view.export.is_none() && ready(&view.state) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "Timed out. {:?}",
            view.notice
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn desktop_layout_navigation_and_sample_evidence() {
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
            let run = |app: &mut Workbench, events| {
                let input = RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                };
                let mut output =
                    ctx.run_ui(input, |ui| app.ui(ui, &mut eframe::Frame::_new_kittest()));
                output.textures_delta.clear();
                output
            };
            run(&mut app, vec![]);
            let rail = run(&mut app, vec![]);
            run(&mut app, click(find(&rail, icon::GRAPH)));
            assert!(app.rail.selected == Protocol::Profinet);
            run(&mut app, vec![]);
            let idle = run(&mut app, vec![]);
            for mode in ["Direct IO", "Passive", "Commission"] {
                let bounds = find(&idle, &format!("{mode}    ·    Unavailable"));
                run(&mut app, click(bounds));
                assert!(app.profinet.monitor.is_none());
            }
            let start = find(&idle, "Start lab");
            assert!(screen.contains_rect(start));
            // Traverse the actual focus order and activate Start with Enter.
            for _ in 0..40 {
                run(&mut app, key(Key::Tab));
                let focused = ctx.memory(|m| m.focused());
                if focused
                    .and_then(|id| ctx.read_response(id))
                    .is_some_and(|r| r.rect.contains(start.center()))
                {
                    break;
                }
            }
            run(&mut app, key(Key::Enter));
            assert!(app.profinet.monitor.is_some());
            wait(&mut app.profinet, |s| s.streams.len() == 2);
            run(&mut app, vec![]);
            let running = run(&mut app, vec![]);
            assert!(screen.contains_rect(find(&running, "DC voltage")));
            assert!(screen.contains_rect(find(&running, "DC current")));
            assert!(screen.contains_rect(find(&running, "Temperature")));
            assert!(screen.contains_rect(find(&running, "FRAME")));
            run(&mut app, click(find(&running, "Bad quality")));
            wait(&mut app.profinet, |s| s.streams[0].watch[0].stale);
            assert_eq!(
                app.profinet.state.streams[0].watch[0].latest.quality,
                Quality::Invalid
            );
            let bad = run(&mut app, vec![]);
            find(&bad, "0  Invalid");
            run(&mut app, click(find(&bad, "Restore")));
            wait(&mut app.profinet, |s| {
                s.streams[0].watch[0].latest.quality == Quality::Good
            });
            let output = run(&mut app, vec![]);
            let link = app.profinet.state.streams[0].watch[0].latest.link;
            run(&mut app, click(find(&output, &link.number.to_string())));
            wait(&mut app.profinet, |s| s.pinned.is_some());
            assert_eq!(app.profinet.state.pinned.as_ref().unwrap().link, link);
            run(&mut app, vec![]);
            let traffic = run(&mut app, vec![]);
            find(&traffic, "Pinned");
            find(&traffic, "Quality 27   A5");
            find(&traffic, "IOPS 42   80");
            run(&mut app, click(find(&traffic, "Diagnostics")));
            let diagnostics = run(&mut app, vec![]);
            find(&diagnostics, "STREAMS");
            let id = app.profinet.state.streams[0].id;
            find(
                &diagnostics,
                &format!(
                    "Stream {id}   ·   C000    02:00:00:00:00:02  to  02:00:00:00:00:01    VLAN 0"
                ),
            );
            find(&diagnostics, "EVENTS");
            // Switching away leaves the independent worker and pin alive.
            app.rail.selected = Protocol::Mqtt;
            run(&mut app, vec![]);
            wait(&mut app.profinet, |s| s.stats.frames > link.number + 2);
            assert_eq!(app.profinet.state.pinned.as_ref().unwrap().link, link);
            app.rail.selected = Protocol::Profinet;
            let output = run(&mut app, vec![]);
            run(&mut app, click(find(&output, "Stop")));
            wait(&mut app.profinet, |s| !s.running);
            let stopped = run(&mut app, vec![]);
            run(&mut app, click(find(&stopped, "Reset")));
            wait(&mut app.profinet, |s| s.source.is_none());
            assert!(app.profinet.state.pinned.is_none());
        }
    }
}

#[test]
fn replay_maps_explicitly_and_reports_late_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("local.pcap");
    write_lab_pcap(&path).unwrap();
    let mut view = View::default();
    view.send(Command::Replay(path.clone(), Fcs::Unknown));
    wait(&mut view, |s| s.eof);
    assert_eq!(view.state.streams[0].layout, Layout::Raw);
    assert!(view.state.samples.is_empty());
    let id = view.state.streams[0].id;
    view.send(Command::Map(id, Layout::Demo));
    wait(&mut view, |s| s.streams[0].watch.len() == 3);
    let csv = dir.path().join("export.csv");
    let pcap = dir.path().join("export.pcap");
    for (is_csv, output) in [(true, csv), (false, pcap)] {
        view.save_to(is_csv, output.clone());
        wait(&mut view, |_| true);
        assert!(view.notice.as_ref().unwrap().is_ok());
        assert!(output.metadata().unwrap().len() > 24);
    }
    // A manual point without IOPS is visible but cannot become a good sample.
    let map = Mapping {
        bytes: 40,
        ..Mapping::default()
    };
    view.send(Command::Map(id, Layout::Manual(map)));
    wait(&mut view, |s| s.streams[0].watch.len() == 1);
    let point = &view.state.streams[0].watch[0];
    assert_eq!(point.latest.quality, Quality::Unknown);
    assert!(point.good.is_none());
    let frame = point.latest.link.number.to_string();
    let ctx = Context::default();
    let c = Palette::new(true);
    c.apply(&ctx, true);
    let run = |view: &mut View, events| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960., 620.))),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| view.panels(ui, c));
        output.textures_delta.clear();
        output
    };
    run(&mut view, vec![]);
    let output = run(&mut view, vec![]);
    find(&output, "DECODED");
    find(&output, "32896.0 ");
    find(&output, "Unknown");
    run(&mut view, click(find(&output, &frame)));
    wait(&mut view, |s| s.pinned.is_some());
    run(&mut view, vec![]);
    let traffic = run(&mut view, vec![]);
    find(&traffic, "Decoded   32896.0 ");
    let len = path.metadata().unwrap().len();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(len - 1)
        .unwrap();
    view.send(Command::Replay(path, Fcs::Unknown));
    wait(&mut view, |s| !s.running && !s.eof);
    assert!(
        view.notice
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap_err()
            .contains("Replay stopped")
    );
}
