use super::*;

pub(super) struct Request {
    operation: Operation,
    input: String,
    repetitions: String,
    non_repeaters: String,
    limit: String,
    pub sequence: Option<u64>,
    selection: usize,
    failure: Option<String>,
}

impl Default for Request {
    fn default() -> Self {
        Self {
            operation: Operation::Get,
            input: "1.3.6.1.2.1.1.3.0".into(),
            repetitions: "10".into(),
            non_repeaters: "0".into(),
            limit: "100".into(),
            sequence: None,
            selection: 0,
            failure: None,
        }
    }
}

impl Request {
    pub(super) fn completed(&mut self, session: &Session) {
        if self.sequence == Some(session.sequence) {
            self.failure = session.error.clone();
        }
    }

    pub(super) fn failure(&self, session: &Session) -> Option<&str> {
        (self.sequence == Some(session.sequence))
            .then_some(self.failure.as_deref())
            .flatten()
    }

    fn walking(&self) -> bool {
        matches!(self.operation, Operation::Walk | Operation::BulkWalk)
    }
    fn bulk(&self) -> bool {
        matches!(self.operation, Operation::GetBulk | Operation::BulkWalk)
    }

    fn send(&self, session: &mut Session, catalog: &Catalog) -> Result<(), String> {
        let oids = self
            .input
            .split(',')
            .take(engine::snmp::LIMIT + 1)
            .map(|text| catalog.resolve(text))
            .collect::<Result<Vec<_>, _>>()?;
        let non_repeaters = if self.operation == Operation::GetBulk {
            parse(&self.non_repeaters, "non-repeaters")?
        } else {
            0
        };
        let repetitions = if self.bulk() {
            parse(&self.repetitions, "max repetitions")?
        } else {
            1
        };
        let limit = if self.walking() {
            parse(&self.limit, "row limit")?
        } else {
            1
        };
        session.request(self.operation, oids, non_repeaters, repetitions, limit)
    }

    fn form(&mut self, ui: &mut Ui, c: Palette, ready: bool) -> bool {
        let mut changed = false;
        ui.heading("Read request");
        ui.horizontal_wrapped(|ui| {
            for op in [
                Operation::Get,
                Operation::GetNext,
                Operation::GetBulk,
                Operation::Walk,
                Operation::BulkWalk,
            ] {
                changed |= ui
                    .selectable_value(&mut self.operation, op, op.to_string())
                    .changed();
            }
        });
        ui.add_space(5.);
        let mut run = false;
        let count = usize::from(self.bulk())
            + usize::from(self.walking())
            + usize::from(self.operation == Operation::GetBulk);
        let width = (ui.available_width() - count as f32 * 134. - 104.).max(170.);
        ui.horizontal_wrapped(|ui| {
            let label = if self.walking() {
                "SUBTREE OID"
            } else {
                "OIDS OR NAMES"
            };
            changed |= field(ui, c, label, &mut self.input, width, 65536);
            if self.bulk() {
                changed |= field(ui, c, "MAX REPETITIONS", &mut self.repetitions, 116., 3);
            }
            if self.operation == Operation::GetBulk {
                changed |= field(ui, c, "NON-REPEATERS", &mut self.non_repeaters, 116., 3);
            }
            if self.walking() {
                changed |= field(ui, c, "ROW LIMIT", &mut self.limit, 104., 5);
            }
            ui.vertical(|ui| {
                ui.label(c.caption(" "));
                run = ui
                    .add_enabled(ready, c.primary("Run").min_size(egui::vec2(88., 26.)))
                    .clicked();
            });
        });
        if changed {
            self.sequence = None;
        }
        ui.weak(if self.walking() {
            "Enter one numeric or symbolic subtree root."
        } else {
            "Separate OIDs with commas. Include the instance, e.g. .0 for a scalar."
        });
        run
    }
}

fn field(ui: &mut Ui, c: Palette, label: &str, text: &mut String, width: f32, max: usize) -> bool {
    ui.vertical(|ui| {
        ui.label(c.caption(label));
        ui.add(
            TextEdit::singleline(text)
                .id_salt(label)
                .desired_width(width)
                .char_limit(max)
                .font(egui::TextStyle::Monospace),
        )
        .changed()
    })
    .inner
}

impl View {
    pub(super) fn run_request(&mut self) {
        self.session.error = self
            .request
            .send(&mut self.session, &self.browser.catalog)
            .err();
        self.request.sequence = self
            .session
            .error
            .is_none()
            .then_some(self.session.sequence);
        self.request.selection = 0;
        self.request.failure = None;
    }

    pub(super) fn requests(&mut self, ui: &mut Ui, c: Palette) {
        if self.request.form(ui, c, self.ready()) {
            self.run_request();
        }
        ui.separator();
        let session = &self.session;
        let rows = if Some(session.sequence) == self.request.sequence {
            &session.results[..]
        } else {
            &[]
        };
        if let Some(error) = self.request.failure(session) {
            ui.colored_label(c.error, RichText::new("Request failed").heading());
            ui.label(error);
            if rows.is_empty() {
                return;
            }
        }
        let mut watch = None;
        ui.horizontal_wrapped(|ui| {
            ui.heading("Results");
            if !rows.is_empty() {
                let time = session.observed.as_deref().map(clock).unwrap_or("—");
                ui.colored_label(
                    c.accent,
                    format!(
                        "{}   ·   {}   ·   {time} UTC",
                        count_label(rows.len(), "object", "objects"),
                        latency(session.elapsed)
                    ),
                );
                if ui.button("Add to watch").clicked() {
                    watch = Some(rows[self.request.selection].oid.clone());
                }
            }
        });
        if rows.is_empty() {
            ui.weak(if !session.ready {
                "Connect to an agent to run a request."
            } else if session.polling {
                "Stop polling to run a request."
            } else {
                "No results."
            });
            return;
        }
        let catalog = &self.browser.catalog;
        let columns = [
            ("OID", 0.28),
            ("NAME", 0.22),
            ("TYPE", 0.15),
            ("VALUE", 0.22),
            ("STATUS", 0.13),
        ];
        if let Some(i) = table(
            ui,
            c,
            columns,
            rows.len(),
            Some(self.request.selection),
            |i| {
                let row = &rows[i];
                let name = object_name(catalog, &row.oid);
                let oid = row.oid.to_string();
                let status = if row.value.is_exception() {
                    ("Exception".into(), c.warn)
                } else {
                    ("Good".into(), c.accent)
                };
                [
                    (oid.clone(), c.blue),
                    (if name == oid { "—".into() } else { name }, c.text),
                    (type_name(&row.value).into(), c.quiet),
                    (catalog.display(&row.oid, &row.value), c.text),
                    status,
                ]
            },
        ) {
            self.request.selection = i;
        }
        ui.separator();
        let selected = &rows[self.request.selection];
        ScrollArea::vertical()
            .id_salt(("Result", self.request.selection))
            .show(ui, |ui| {
                binding(ui, c, catalog, &selected.oid, &selected.value);
            });
        if let Some(oid) = watch {
            self.add_watch(oid);
        }
    }
}
