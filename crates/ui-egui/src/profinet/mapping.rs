use crate::Palette;
use egui::{ComboBox, DragValue, TextEdit, Ui};
use engine::profinet::*;

pub(super) fn title(layout: &Layout) -> &'static str {
    match layout {
        Layout::Raw => "Raw Ethernet",
        Layout::Demo => "Demo inputs   /   3 channels",
        Layout::DemoReturn => "Demo return   /   Status only",
        Layout::Manual(m) => match m.direction {
            Direction::Input => "Manual inputs",
            Direction::Output => "Manual outputs",
        },
    }
}

#[derive(Default)]
pub(super) struct Editor {
    stream: Option<u64>,
    draft: Layout,
    point: usize,
}

impl Editor {
    pub fn show(&mut self, ui: &mut Ui, c: Palette, stream: &Stream, fcs: Fcs) -> Option<Layout> {
        if !(0xc000..=0xfbff).contains(&stream.key.frame_id) {
            ui.weak("Only RT_CLASS_1 cyclic streams support layouts.");
            return None;
        }
        if fcs == Fcs::Unknown {
            ui.colored_label(
                c.warn,
                "Select the file’s FCS convention and restart replay to decode.",
            );
            return None;
        }
        if self.stream != Some(stream.id) {
            self.stream = Some(stream.id);
            self.draft = stream.layout.clone();
            self.point = 0;
        }
        let mut apply = false;
        ui.horizontal(|ui| {
            ComboBox::from_id_salt("mapping")
                .width(210.)
                .selected_text(title(&self.draft))
                .show_ui(ui, |ui| {
                    for layout in [Layout::Raw, Layout::Demo, Layout::DemoReturn] {
                        let name = title(&layout);
                        ui.selectable_value(&mut self.draft, layout, name);
                    }
                    if ui
                        .selectable_label(matches!(self.draft, Layout::Manual(_)), "Manual…")
                        .clicked()
                        && !matches!(self.draft, Layout::Manual(_))
                    {
                        self.draft = Layout::Manual(Mapping::default());
                    }
                });
            apply = ui
                .add_enabled(self.draft != stream.layout, c.primary("Apply layout"))
                .clicked();
            if ui.button("Revert edits").clicked() {
                self.draft = stream.layout.clone();
            }
        });
        match &mut self.draft {
            Layout::Manual(m) => {
                ui.collapsing("Edit manual layout", |ui| manual(ui, m, &mut self.point));
            }
            Layout::Demo | Layout::DemoReturn => {
                ui.weak("Use only for a matching demo stream at 16 ms.");
            }
            Layout::Raw => {}
        }
        apply.then(|| self.draft.clone())
    }
}

fn manual(ui: &mut Ui, m: &mut Mapping, index: &mut usize) {
    ui.horizontal(|ui| {
        ui.selectable_value(&mut m.direction, Direction::Input, "Input");
        ui.selectable_value(&mut m.direction, Direction::Output, "Output");
        ui.label("IO bytes");
        ui.add(DragValue::new(&mut m.bytes).range(1..=1494));
        ui.label("Padding");
        ui.add(DragValue::new(&mut m.padding).range(0..=1494));
    });
    ui.horizontal(|ui| {
        let mut period = m.period_ms.is_some();
        if ui.checkbox(&mut period, "Known period (ms)").changed() {
            m.period_ms = period.then_some(16);
        }
        if let Some(ms) = &mut m.period_ms {
            ui.add(DragValue::new(ms).range(1..=1023));
        }
    });
    ui.weak("Offsets start after FrameID. IO bytes include status and exclude padding.");
    ui.horizontal(|ui| {
        *index = (*index).min(m.points.len().saturating_sub(1));
        ComboBox::from_id_salt("point")
            .selected_text(format!("Point {} of {}", *index + 1, m.points.len()))
            .show_ui(ui, |ui| {
                for (i, p) in m.points.iter().enumerate() {
                    ui.selectable_value(index, i, format!("{}   {}", i + 1, p.name));
                }
            });
        if ui
            .add_enabled(m.points.len() < 256, egui::Button::new("Add point"))
            .clicked()
        {
            *index = m.points.len();
            m.points.push(Point::default());
        }
        if ui
            .add_enabled(m.points.len() > 1, egui::Button::new("Remove"))
            .clicked()
        {
            m.points.remove(*index);
            *index = index.saturating_sub(1);
        }
    });
    let Some(point) = m.points.get_mut(*index) else {
        return;
    };
    ui.horizontal(|ui| {
        ui.label("Name");
        ui.add(
            TextEdit::singleline(&mut point.name)
                .desired_width(194.)
                .char_limit(100),
        );
        ui.label("Unit");
        ui.add(
            TextEdit::singleline(&mut point.unit)
                .desired_width(98.)
                .char_limit(24),
        );
    });
    ui.horizontal(|ui| {
        ui.label("Offset");
        ui.add(DragValue::new(&mut point.offset).range(0..=1493));
        ComboBox::from_id_salt("kind")
            .selected_text(format!("{:?}", point.kind))
            .show_ui(ui, |ui| {
                for kind in [
                    Kind::Bit(0),
                    Kind::I16,
                    Kind::U16,
                    Kind::I32,
                    Kind::U32,
                    Kind::F32,
                ] {
                    ui.selectable_value(&mut point.kind, kind, format!("{kind:?}"));
                }
            });
        if let Kind::Bit(bit) = &mut point.kind {
            ui.label("Bit");
            ui.add(DragValue::new(bit).range(0..=7));
        } else {
            ui.checkbox(&mut point.little_endian, "Little endian");
        }
        ui.label("Scale");
        ui.add(DragValue::new(&mut point.scale).speed(0.01));
    });
    for (title, status) in [("IOPS", &mut point.iops), ("IOCS", &mut point.iocs)] {
        ui.horizontal(|ui| {
            let mut enabled = status.is_some();
            if ui.checkbox(&mut enabled, title).changed() {
                *status = enabled.then_some(Status {
                    offset: 0,
                    mask: 0x80,
                });
            }
            if let Some(s) = status {
                ui.label("Offset");
                ui.add(DragValue::new(&mut s.offset).range(0..=1493));
                ui.label("Mask (hex)");
                ui.add(DragValue::new(&mut s.mask).hexadecimal(2, false, true));
            }
        });
    }
    ui.weak("Without IOPS, quality remains unknown. IOCS is independent feedback.");
}
