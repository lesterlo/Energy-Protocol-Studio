//! Device definitions never provide a connection or initiate I/O on import.
use super::{Entry, Palette, Session};
use egui::{Button, ComboBox, DragValue, Modal, ScrollArea, TextEdit, Ui};
use egui_extras::{Column, TableBuilder};
use engine::modbus::template::{Point, Template};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
};

#[derive(Default)]
pub(super) struct Templates {
    pending: Option<Receiver<Result<Loaded, String>>>,
    loaded: Option<Loaded>,
    error: Option<String>,
}

struct Loaded {
    template: Template,
    filename: String,
    rows: Vec<Row>,
    filter: String,
    fc: u8,
    interval: u32,
    detail: Option<usize>,
    metadata: bool,
}

#[derive(Default)]
struct Row {
    selected: bool,
    search: String,
    stale: bool,
    sample: Option<Sample>,
    error: Option<String>,
}

struct Sample {
    frame: Arc<Entry>,
    raw: String,
    value: Result<String, String>,
}

pub(super) struct Inspection {
    pub frame: Arc<Entry>,
    pub offset: usize,
    pub format: engine::modbus::decode::Format,
    pub coil_bit: Option<u8>,
}

impl Templates {
    pub fn opening(&self) -> bool {
        self.pending.is_some()
    }

    fn load(&mut self, path: PathBuf) {
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.error = None;
        std::thread::spawn(move || {
            let result = Template::load(&path).map(|template| {
                Loaded::new(
                    template,
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                )
            });
            let _ = tx.send(result);
        });
    }

    pub fn refresh(&mut self) {
        let Some(rx) = &self.pending else {
            return;
        };
        match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => self.error = Some("Template loader stopped".into()),
            Ok(Err(error)) => self.error = Some(format!("Import failed. {error}")),
            Ok(Ok(loaded)) => self.loaded = Some(loaded),
        }
        self.pending = None;
    }

    pub fn stale(&mut self) {
        if let Some(loaded) = &mut self.loaded {
            for row in &mut loaded.rows {
                row.stale = true;
            }
        }
    }

    pub fn record(&mut self, frame: &Arc<Entry>) {
        let Some(loaded) = &mut self.loaded else {
            return;
        };
        for &index in &frame.exchange.indices {
            let Some(row) = loaded.rows.get_mut(index) else {
                continue;
            };
            let point = &loaded.template.points[index];
            match point.wire(&frame.exchange) {
                Ok(bytes) => {
                    row.sample = Some(Sample {
                        frame: frame.clone(),
                        raw: super::hex(&bytes),
                        value: point.decode(&frame.exchange).map(|v| v.to_string()),
                    });
                    row.stale = false;
                    row.error = None;
                }
                Err(error) => {
                    row.stale = true;
                    row.error = Some(error);
                }
            }
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        c: Palette,
        session: &mut Session,
        locked: bool,
    ) -> Option<Inspection> {
        let modal_open = self
            .loaded
            .as_ref()
            .is_some_and(|l| l.detail.is_some() || l.metadata);
        let editable = !locked && !self.opening() && !modal_open;
        let open = ui
            .horizontal(|ui| {
                let label = if self.loaded.is_some() {
                    "Replace…"
                } else {
                    "Open JSON…"
                };
                let open = ui
                    .add_enabled(editable, c.primary(label))
                    .on_hover_text("Open template (Ctrl or Command + O)")
                    .clicked();
                if self.opening() {
                    ui.spinner();
                }
                if self.loaded.is_some() && ui.add_enabled(editable, Button::new("Close")).clicked()
                {
                    self.loaded = None;
                    self.error = None;
                }
                if let Some(loaded) = &mut self.loaded {
                    if ui.button("Details").clicked() {
                        loaded.metadata = true;
                    }
                    let title = format!(
                        "{}   ·   {} points   ·   {} blocks",
                        loaded.template.name,
                        loaded.rows.len(),
                        loaded.template.blocks.len()
                    );
                    ui.add(egui::Label::new(title).truncate())
                        .on_hover_text(&loaded.filename);
                }
                open
            })
            .inner;
        if editable {
            let path = ui.input(|i| {
                i.raw
                    .dropped_files
                    .first()
                    .map(|file| file.path().to_path_buf())
            });
            if let Some(path) = path {
                self.load(path);
            } else if (open
                || ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::O)))
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Modbus JSON", &["json", "JSON"])
                    .pick_file()
            {
                self.load(path);
            }
        }
        if let Some(error) = &self.error {
            ui.add(egui::Label::new(egui::RichText::new(error).color(c.error)).truncate())
                .on_hover_text(error);
        }
        let Some(loaded) = self.loaded.as_mut() else {
            ui.add_space(14.);
            ui.heading("Device Template");
            ui.weak("Open a gateway profile or a Modbus register map. You can also drop a JSON file here.");
            ui.weak("Select points and connect to a device to read them.");
            return None;
        };
        loaded.show(
            ui,
            c,
            session,
            locked || self.pending.is_some(),
            &mut self.error,
        )
    }
}

impl Loaded {
    fn new(template: Template, filename: String) -> Self {
        let rows = template
            .points
            .iter()
            .map(|point| Row {
                search: format!(
                    "{} {} {} {} {} {} {} {} {}",
                    point.id,
                    point.name,
                    point.address,
                    point.unit,
                    point.source,
                    point.format.kind,
                    point.attribute.as_deref().unwrap_or_default(),
                    point.period_label.as_deref().unwrap_or_default(),
                    point.period.as_deref().unwrap_or_default()
                )
                .to_lowercase(),
                ..Default::default()
            })
            .collect();
        Self {
            template,
            filename,
            rows,
            filter: String::new(),
            fc: 0,
            interval: 1000,
            metadata: false,
            detail: None,
        }
    }

    fn visible(&self) -> Vec<usize> {
        let needle = self.filter.trim().to_lowercase();
        self.rows
            .iter()
            .enumerate()
            .filter(|(i, row)| {
                (self.fc == 0 || self.template.points[*i].fc == self.fc)
                    && row.search.contains(&needle)
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        c: Palette,
        session: &mut Session,
        locked: bool,
        error: &mut Option<String>,
    ) -> Option<Inspection> {
        ui.horizontal_wrapped(|ui| {
            ui.add(
                TextEdit::singleline(&mut self.filter)
                    .hint_text("Search points or addresses")
                    .desired_width(192.)
                    .char_limit(128),
            );
            ComboBox::from_id_salt("function filter")
                .width(80.)
                .selected_text(if self.fc == 0 {
                    "All FCs".into()
                } else {
                    format!("FC{:02}", self.fc)
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.fc, 0, "All FCs");
                    for fc in 1..=4 {
                        ui.selectable_value(&mut self.fc, fc, format!("FC{fc:02}"));
                    }
                });
            if ui
                .add_enabled(!locked, Button::new("Select visible"))
                .clicked()
            {
                for i in self.visible() {
                    self.rows[i].selected = true;
                }
            }
            if ui
                .add_enabled(!locked, Button::new("Clear selection"))
                .clicked()
            {
                for row in &mut self.rows {
                    row.selected = false;
                }
            }
        });
        let indices: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.selected.then_some(i))
            .collect();
        let ready = !locked && session.connected() && !indices.is_empty();
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{} selected", indices.len()));
            let once = ui.add_enabled(ready, c.primary("Read once")).clicked();
            let poll = ui
                .add_enabled(ready, Button::new("Start polling"))
                .clicked();
            ui.add_enabled(
                !locked,
                DragValue::new(&mut self.interval)
                    .range(100..=3_600_000)
                    .suffix(" ms"),
            );
            if once || poll {
                *error = self
                    .template
                    .groups(&indices)
                    .and_then(|groups| session.probe(groups, poll.then_some(self.interval)))
                    .err();
            }
        });
        let visible = self.visible();
        let large = ui.available_width() > 760.;
        let mut table = TableBuilder::new(ui)
            .id_salt("template points")
            .striped(true)
            .column(Column::exact(26.))
            .column(Column::remainder())
            .column(Column::exact(90.))
            .column(Column::exact(100.))
            .column(Column::exact(92.));
        if large {
            table = table
                .column(Column::exact(125.))
                .column(Column::exact(102.));
        }
        table
            .header(24., |mut row| {
                for name in [
                    "",
                    "Point",
                    "FC / Offset",
                    "Value",
                    "Quality",
                    "Wire bytes",
                    "UTC",
                ]
                .iter()
                .take(if large { 7 } else { 5 })
                {
                    row.col(|ui| {
                        ui.label(c.caption(*name));
                    });
                }
            })
            .body(|body| {
                body.rows(28., visible.len(), |mut row| {
                    let i = visible[row.index()];
                    let data = &mut self.rows[i];
                    let point = &self.template.points[i];
                    row.col(|ui| {
                        ui.add_enabled(!locked, egui::Checkbox::without_text(&mut data.selected));
                    });
                    row.col(|ui| {
                        let name = if point.compatibility_alias {
                            format!("{} (alias)", point.name)
                        } else {
                            point.name.clone()
                        };
                        if ui
                            .add(Button::new(name).truncate().frame_when_inactive(false))
                            .on_hover_text(format!("{} · View point details", point.id))
                            .clicked()
                        {
                            self.detail = Some(i);
                        }
                    });
                    row.col(|ui| {
                        ui.monospace(format!("{:02} / {}", point.fc, point.address));
                    });
                    let sample = data.sample.as_ref();
                    row.col(|ui| {
                        let value = sample
                            .and_then(|s| s.value.as_ref().ok())
                            .map(|v| format!("{} {}", v, point.unit))
                            .unwrap_or_else(|| "—".into());
                        truncated(ui, &value);
                    });
                    row.col(|ui| {
                        let (quality, color) = match sample {
                            Some(_) if data.stale => ("Stale", c.warn),
                            _ if data.error.is_some() => ("Error", c.error),
                            Some(s) if s.value.is_err() => ("Invalid", c.error),
                            Some(_) => ("Good", c.accent),
                            None => ("Unread", c.quiet),
                        };
                        let response = ui.colored_label(color, quality);
                        if let Some(error) = data
                            .error
                            .as_ref()
                            .or_else(|| sample.and_then(|s| s.value.as_ref().err()))
                        {
                            response.on_hover_text(error);
                        }
                    });
                    if large {
                        row.col(|ui| {
                            if let Some(sample) = sample {
                                truncated(ui, &sample.raw);
                            }
                        });
                        row.col(|ui| {
                            if let Some(sample) = sample {
                                let stamp = &sample.frame.stamp;
                                ui.monospace(stamp.get(11..23).unwrap_or(stamp))
                                    .on_hover_text(stamp);
                            }
                        });
                    }
                });
            });
        if self.metadata {
            let dialog = Modal::new(egui::Id::unique("map details")).show(ui.ctx(), |ui| {
                ui.set_width(500.);
                ScrollArea::vertical().max_height(390.).show(ui, |ui| {
                    ui.heading(&self.template.name);
                    ui.label(&self.filename);
                    ui.label(format!("{} · {}", self.template.schema, self.template.id));
                    if let Some(version) = self.template.register_map_version {
                        ui.label(format!("Register map version {version}"));
                    }
                    if let Some(digest) = &self.template.catalog_digest {
                        ui.monospace(digest);
                    }
                    for block in &self.template.blocks {
                        ui.label(format!(
                            "FC{:02}   {}–{}   {}",
                            block.fc,
                            block.address,
                            u32::from(block.address) + block.quantity - 1,
                            block.name
                        ));
                    }
                });
                if ui.button("Close").clicked() {
                    self.metadata = false;
                }
            });
            if dialog.should_close() {
                self.metadata = false;
            }
        }
        if let Some(i) = self.detail {
            let mut inspect = None;
            let dialog = Modal::new(egui::Id::unique("point details")).show(ui.ctx(), |ui| {
                ui.set_width(510.);
                ScrollArea::vertical().max_height(400.).show(ui, |ui| {
                    inspect = details(ui, &self.template.points[i], &self.rows[i], c);
                });
                if ui.button("Close").clicked() {
                    self.detail = None;
                }
            });
            if inspect.is_some() || dialog.should_close() {
                self.detail = None;
            }
            return inspect;
        }
        None
    }
}

fn truncated(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(text).truncate())
        .on_hover_text(text);
}

fn details(ui: &mut Ui, point: &Point, row: &Row, c: Palette) -> Option<Inspection> {
    let f = &point.format;
    ui.heading(&point.name);
    ui.label(&point.id);
    ui.monospace(format!(
        "FC{:02}  ·  {}  ·  {} × {}  ·  {}",
        point.fc,
        point.address,
        point.quantity(),
        f.kind,
        f.order
    ));
    if point.compatibility_alias {
        ui.colored_label(c.warn, "Compatibility alias");
    }
    for value in [
        Some(&point.source_kind),
        Some(&point.source),
        point.period_label.as_ref(),
        point.period.as_ref(),
        point.attribute.as_ref(),
        point.special_register.as_ref(),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    {
        ui.label(value);
    }
    if let Some(i) = point.attribute_index {
        ui.label(format!("Attribute index {i}"));
    }
    ui.label(format!(
        "Scale {}   ·   Addend {}   ·   Bit {}   ·   Width {}   ·   Length {}",
        f.scale, f.addend, f.bit_offset, f.bit_width, f.length
    ));
    if !f.invalid_raw.is_empty() {
        ui.label(format!("Invalid raw codes   {}", f.invalid_raw.join(", ")));
    }
    ui.separator();
    if let Some(error) = &row.error {
        ui.colored_label(c.error, error);
    }
    let sample = row.sample.as_ref()?;
    if row.stale {
        ui.colored_label(c.warn, "Stale · last recorded sample");
    }
    ui.label(&sample.frame.title);
    match &sample.value {
        Ok(value) => {
            ui.strong(format!("{value} {}", point.unit));
        }
        Err(error) => {
            ui.colored_label(c.error, error);
        }
    }
    ui.monospace(&sample.raw);
    if ui.button("Open in Hex Viewer").clicked() {
        let offset = point.rx_range(&sample.frame.exchange).ok()?.start;
        let coil_bit = match sample.frame.exchange.request {
            super::Request::Read {
                fc: 1 | 2, address, ..
            } => Some(((point.address - address) % 8) as u8),
            _ => None,
        };
        return Some(Inspection {
            frame: sample.frame.clone(),
            offset,
            format: f.clone(),
            coil_bit,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> Loaded {
        let template = Template::parse(
            br#"{
            "id":"test","display_name":"Meter","points":[
                {"id":"a","display_name":"Voltage","address":100},
                {"id":"b","display_name":"Current","address":101,"function_code":4}
            ]
        }"#,
        )
        .unwrap();
        Loaded::new(template, "meter.json".into())
    }

    #[test]
    fn filters_leave_hidden_selections_intact() {
        let mut loaded = example();
        assert!(
            loaded
                .rows
                .iter()
                .all(|r| !r.selected && r.sample.is_none())
        );
        loaded.filter = " VoltAGE ".into();
        assert_eq!(loaded.visible(), [0]);
        loaded.rows[0].selected = true;
        loaded.fc = 4;
        assert!(loaded.visible().is_empty());
        loaded.filter = "101".into();
        assert_eq!(loaded.visible(), [1]);
        assert!(loaded.rows[0].selected);
        assert!(!loaded.rows[1].selected);
    }

    #[test]
    fn failed_replacement_preserves_map_and_selection() {
        let (tx, rx) = mpsc::channel();
        let mut loaded = example();
        loaded.rows[1].selected = true;
        let mut templates = Templates {
            pending: Some(rx),
            loaded: Some(loaded),
            error: None,
        };
        templates.refresh();
        assert!(templates.opening());
        tx.send(Err("Invalid point".into())).unwrap();
        templates.refresh();
        assert!(!templates.opening());
        assert!(templates.error.unwrap().contains("Invalid point"));
        let loaded = templates.loaded.unwrap();
        assert_eq!(loaded.filename, "meter.json");
        assert!(loaded.rows[1].selected);
    }
}
