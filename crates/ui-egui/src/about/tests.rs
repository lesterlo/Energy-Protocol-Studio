use crate::{BUILD_VERSION, Palette, Workbench, icon, navigation::Protocol};
use eframe::App;
use egui::{
    Context, Event, FullOutput, Key, Modifiers, OutputCommand, Pos2, RawInput, Rect, Shape, vec2,
};

fn click(pos: Pos2) -> Vec<Event> {
    let button = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    vec![Event::PointerMoved(pos), button(true), button(false)]
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        modifiers,
        physical_key: None,
        pressed: true,
        repeat: false,
    }
}

fn text_rect(output: &FullOutput, label: &str) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Text(t) if t.galley.text() == label => Some(t.visual_bounding_rect()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("Missing {label}"))
}

#[test]
fn about_is_available_in_each_workspace_without_changing_selection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let ctx = Context::default();
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = Workbench::new(
        &creation,
        engine::Session::open(path.clone()).unwrap(),
        path,
    );
    for (protocol, dark, size) in [
        (Protocol::Iec, true, vec2(1360., 850.)),
        (Protocol::Modbus, false, vec2(960., 620.)),
        (Protocol::Bacnet, true, vec2(960., 620.)),
        (Protocol::Mqtt, true, vec2(960., 620.)),
        (Protocol::EthernetIp, false, vec2(960., 620.)),
        (Protocol::Profinet, true, vec2(960., 620.)),
        (Protocol::Snmp, false, vec2(960., 620.)),
    ] {
        app.rail.selected = protocol;
        app.colors = Palette::new(dark);
        app.colors.apply(&ctx, dark);
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        let run = |app: &mut Workbench, events| {
            let input = RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| app.ui(ui, &mut eframe::Frame::_new_kittest()));
            output.textures_delta.clear();
            output
        };
        run(&mut app, vec![]);
        let rail = run(&mut app, vec![]);
        let about = if protocol == Protocol::Modbus {
            run(&mut app, click(text_rect(&rail, icon::LIST).center()));
            let expanded = run(&mut app, vec![]);
            text_rect(&expanded, &format!("{}    About", icon::INFO))
        } else {
            text_rect(&rail, icon::INFO)
        };
        assert!(about.center().y > screen.bottom() - 60.);
        run(&mut app, click(about.center()));
        assert!(app.dialogs.about);
        run(&mut app, vec![key(Key::K, Modifiers::COMMAND)]);
        assert!(app.dialogs.palette.is_none());
        let output = run(&mut app, vec![]);
        assert!(screen.contains_rect(text_rect(&output, "Energy Protocol Studio")));
        assert!(screen.contains_rect(text_rect(&output, BUILD_VERSION)));
        assert!(screen.contains_rect(text_rect(&output, "EtherNet/IP")));
        assert!(screen.contains_rect(text_rect(&output, "v2c and v3  ·  Read only")));
        assert!(screen.contains_rect(text_rect(&output, "Close")));
        let copy = text_rect(&output, "Copy version");
        assert!(screen.contains_rect(copy));
        let copied = run(&mut app, click(copy.center()));
        assert!(
            copied
                .platform_output
                .commands
                .contains(&OutputCommand::CopyText(BUILD_VERSION.to_owned()))
        );
        if protocol == Protocol::Bacnet {
            run(&mut app, click(text_rect(&output, "Close").center()));
        } else {
            run(&mut app, vec![key(Key::Escape, Modifiers::NONE)]);
        }
        assert!(!app.dialogs.about);
        assert!(app.rail.selected == protocol);
        assert!(app.pending.is_empty());
    }
}
