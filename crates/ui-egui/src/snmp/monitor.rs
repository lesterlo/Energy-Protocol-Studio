use super::*;

pub(super) struct Watch {
    pub selection: Option<Oid>,
    interval: String,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            selection: None,
            interval: "1000".into(),
        }
    }
}

impl View {
    pub(super) fn watch(&mut self, ui: &mut Ui, c: Palette) {
        ui.heading("Watch list");
        let enabled = self.ready() && !self.session.watches.is_empty();
        let session = &mut self.session;
        let selection = &mut self.watch.selection;
        if session.watches.is_empty() {
            *selection = None;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Interval (ms)");
            ui.add_enabled(
                !session.polling,
                TextEdit::singleline(&mut self.watch.interval)
                    .desired_width(84.)
                    .char_limit(10),
            );
            if session.polling {
                if ui.add(c.primary("Stop polling")).clicked() {
                    session.error = session.poll(false, 0).err();
                }
            } else {
                if ui
                    .add_enabled(enabled, c.primary("Start polling"))
                    .clicked()
                {
                    session.error = parse(&self.watch.interval, "polling interval")
                        .and_then(|ms| session.poll(true, ms))
                        .err();
                }
                if ui.add_enabled(enabled, Button::new("Read once")).clicked() {
                    session.error = session.read_watches().err();
                }
            }
            if ui
                .add_enabled(selection.is_some() && !session.busy, Button::new("Remove"))
                .clicked()
                && let Some(oid) = selection.take()
            {
                session.watch_remove(&oid);
            }
        });
        let rows = &session.watches;
        if rows.is_empty() {
            ui.weak("Add objects from MIB Browser or Requests.");
            return;
        }
        let selected = rows
            .iter()
            .position(|r| Some(&r.oid) == selection.as_ref())
            .unwrap_or(0);
        let good = rows
            .iter()
            .filter(|w| w.latest.is_some() && w.error.is_none())
            .count();
        let stale = rows
            .iter()
            .filter(|w| w.latest.is_some() && w.error.is_some())
            .count();
        let failed = rows
            .iter()
            .filter(|w| w.latest.is_none() && w.error.is_some())
            .count();
        ui.weak(format!(
            "{}   ·   {good} good   ·   {stale} stale   ·   {failed} failed",
            count_label(rows.len(), "object", "objects")
        ));
        let catalog = &self.browser.catalog;
        let columns = [
            ("OBJECT", 0.23),
            ("TYPE", 0.15),
            ("VALUE", 0.21),
            ("QUALITY", 0.13),
            ("LAST GOOD (UTC)", 0.17),
            ("LATENCY", 0.11),
        ];
        let selected = table(ui, c, columns, rows.len(), Some(selected), |i| {
            let w = &rows[i];
            let (quality, color) = match (&w.latest, w.error.as_deref()) {
                (Some(_), Some(_)) => ("Stale", c.warn),
                (Some(_), None) => ("Good", c.accent),
                (None, Some(e)) if e.starts_with("Timeout") => ("Timeout", c.error),
                (None, Some(_)) => ("Failed", c.error),
                (None, None) => ("Waiting", c.quiet),
            };
            let kind = w
                .latest
                .as_ref()
                .map_or_else(|| "—".into(), |v| type_name(v).into());
            let value = w
                .latest
                .as_ref()
                .map_or_else(|| "—".into(), |v| catalog.display(&w.oid, v));
            [
                (object_name(catalog, &w.oid), c.blue),
                (kind, c.quiet),
                (value, if w.error.is_some() { color } else { c.text }),
                (quality.into(), color),
                (
                    w.observed.as_deref().map(clock).unwrap_or("—").into(),
                    c.quiet,
                ),
                (
                    if w.error.is_some() {
                        "—".into()
                    } else {
                        latency(w.latency)
                    },
                    c.quiet,
                ),
            ]
        })
        .unwrap_or(selected);
        let watch = &rows[selected];
        *selection = Some(watch.oid.clone());
        ui.separator();
        ScrollArea::vertical()
            .id_salt(("Watch", selected))
            .show(ui, |ui| {
                if let Some(error) = &watch.error {
                    ui.colored_label(c.warn, error);
                    if watch.latest.is_some() {
                        ui.weak("Showing the last good value.");
                    }
                }
                if let Some(timestamp) = &watch.observed {
                    ui.weak(format!("Last good   {timestamp}"));
                }
                binding(
                    ui,
                    c,
                    catalog,
                    &watch.oid,
                    watch.latest.as_ref().unwrap_or(&Value::Null),
                );
            });
    }

    pub(super) fn traffic(&mut self, ui: &mut Ui, c: Palette) {
        let session = &mut self.session;
        ui.horizontal_wrapped(|ui| {
            ui.heading("Traffic inspector");
            ui.weak(count_label(session.traffic.len(), "entry", "entries"));
            if ui
                .add_enabled(!session.busy && !session.polling, Button::new("Clear log"))
                .clicked()
            {
                session.traffic.clear();
                self.frame = None;
            }
        });
        ui.weak("Logical exchanges include retry and discovery bytes. Credentials and raw packets are excluded.");
        let log = &session.traffic;
        if log.is_empty() {
            ui.weak("No traffic yet.");
            return;
        }
        let selected = log
            .iter()
            .rev()
            .position(|f| Some((f.id, f.tx)) == self.frame);
        if selected.is_none() {
            self.frame = None;
        }
        let columns = [
            ("UTC", 0.18),
            ("DIR", 0.09),
            ("ID", 0.09),
            ("BYTES", 0.11),
            ("OPERATION", 0.19),
            ("MESSAGE", 0.34),
        ];
        let entry = |i: usize| &log[log.len() - 1 - i];
        let selected = if let Some(i) = table(
            ui,
            c,
            columns,
            log.len(),
            Some(selected.unwrap_or(0)),
            |i| {
                let frame = entry(i);
                let (dir, color) = if frame.tx {
                    ("TX", c.blue)
                } else if frame.received {
                    ("RX", c.accent)
                } else {
                    ("Local", c.warn)
                };
                [
                    (clock(&frame.time).into(), c.quiet),
                    (dir.into(), color),
                    (frame.id.to_string(), c.text),
                    (frame.bytes.to_string(), c.text),
                    (frame.operation.to_string(), c.text),
                    (frame.status.clone(), color),
                ]
            },
        ) {
            let frame = entry(i);
            self.frame = Some((frame.id, frame.tx));
            i
        } else {
            selected.unwrap_or(0)
        };
        let frame = entry(selected);
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(
                c.accent,
                format!("{}    /    Request {}", frame.operation, frame.id),
            );
            if self.frame.is_some() && ui.button("Follow latest").clicked() {
                self.frame = None;
            }
        });
        ScrollArea::vertical()
            .id_salt(("Exchange", frame.id, frame.tx))
            .show(ui, |ui| {
                ui.weak(self.connection.endpoint());
                for part in log.iter().filter(|part| part.id == frame.id) {
                    let label = if part.tx {
                        "TX"
                    } else if part.received {
                        "RX"
                    } else {
                        "Local"
                    };
                    ui.monospace(format!(
                        "{label}   {}   ·   {} bytes   ·   {}",
                        part.time, part.bytes, part.status
                    ));
                    if part.latency.is_some() {
                        ui.weak(format!("Latency   {}", latency(part.latency)));
                    }
                }
                ui.label(c.caption(count_label(frame.bindings.len(), "BINDING", "BINDINGS")));
                for row in &frame.bindings {
                    binding(ui, c, &self.browser.catalog, &row.oid, &row.value);
                    ui.separator();
                }
            });
    }
}
