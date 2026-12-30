use super::*;
use engine::snmp::{mib::Kind, parse_oid};
use std::{
    collections::HashSet,
    fmt::Write,
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
};

#[derive(Default)]
pub(super) struct Browser {
    pub catalog: Catalog,
    pub error: Option<String>,
    pending: Option<Receiver<Result<Catalog, String>>>,
    filter: String,
    selected: Option<usize>,
    instance: String,
    collapsed: HashSet<Row>,
    rows: Vec<(Row, usize, bool)>,
    sequence: Option<u64>,
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
enum Row {
    Module(usize),
    Node(usize),
}

impl Browser {
    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }

    pub fn load(&mut self, paths: Vec<PathBuf>) {
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.error = None;
        std::thread::spawn(move || {
            let _ = tx.send(Catalog::from_files(&paths));
        });
    }

    pub fn refresh(&mut self) -> bool {
        let Some(rx) = &self.pending else {
            return false;
        };
        let loaded = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err("MIB loader stopped.".into()),
        };
        self.pending = None;
        match loaded {
            Ok(catalog) => {
                *self = Self {
                    catalog,
                    ..Default::default()
                };
                self.rebuild();
                true
            }
            Err(e) => {
                self.error = Some(e);
                false
            }
        }
    }

    // Flatten expanded branches only on search or toggle. Long vendor MIBs
    // then cost one widget per visible row, independent of the node count.
    fn rebuild(&mut self) {
        let nodes = self.catalog.entries();
        self.rows.clear();
        let query = self
            .filter
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase();
        let mut module = "";
        let mut ancestors: Vec<usize> = Vec::new();
        let mut hidden = None;
        for (i, node) in nodes.iter().enumerate() {
            if !query.is_empty() {
                if node.name.to_ascii_lowercase().contains(&query)
                    || node.module.to_ascii_lowercase().contains(&query)
                    || node.oid.to_string().contains(&query)
                {
                    self.rows.push((Row::Node(i), 0, false));
                }
                continue;
            }
            if node.module != module {
                module = &node.module;
                ancestors.clear();
                self.rows.push((Row::Module(i), 0, true));
                hidden = self.collapsed.contains(&Row::Module(i)).then_some(0);
            }
            while ancestors
                .last()
                .is_some_and(|&p| !node.oid.starts_with(&nodes[p].oid))
            {
                ancestors.pop();
            }
            let depth = ancestors.len() + 1;
            let branch = nodes
                .get(i + 1)
                .is_some_and(|n| n.module == module && n.oid.starts_with(&node.oid));
            if branch {
                ancestors.push(i);
            }
            if hidden.is_some_and(|d| depth > d) {
                continue;
            }
            self.rows.push((Row::Node(i), depth, branch));
            hidden = self.collapsed.contains(&Row::Node(i)).then_some(depth);
        }
    }

    pub fn select(&mut self, i: usize) {
        self.selected = Some(i);
        self.sequence = None;
        self.instance = if self.catalog.entries()[i].kind == Kind::Scalar {
            "0".into()
        } else {
            String::new()
        };
    }

    fn tree(&mut self, ui: &mut Ui, c: Palette) {
        ui.label(c.caption("OBJECT TREE"));
        let changed = ui
            .add(
                TextEdit::singleline(&mut self.filter)
                    .hint_text("Search by name or OID…")
                    .desired_width(f32::INFINITY)
                    .char_limit(256),
            )
            .changed();
        let mut scroll = ScrollArea::vertical().id_salt("MIB tree");
        if changed {
            self.rebuild();
            scroll = scroll.vertical_scroll_offset(0.);
        }
        if self.rows.is_empty() {
            ui.weak("No matching objects.");
            return;
        }
        let mut toggle = None;
        let mut select = None;
        scroll.show_rows(ui, 26., self.rows.len(), |ui, range| {
            for i in range {
                let (row, depth, branch) = self.rows[i];
                let folded = self.collapsed.contains(&row);
                let (label, selected, tip) = match row {
                    Row::Module(n) => (
                        self.catalog.entries()[n].module.clone(),
                        false,
                        String::new(),
                    ),
                    Row::Node(n) => {
                        let item = &self.catalog.entries()[n];
                        let arc = item.oid.arcs().last().unwrap();
                        (
                            format!("{} ({arc})", item.name),
                            self.selected == Some(n),
                            format!("{}::{}\n{}", item.module, item.name, item.oid),
                        )
                    }
                };
                ui.horizontal(|ui| {
                    ui.add_space(12. * depth.min(5) as f32);
                    if branch && ui.small_button(if folded { "▶" } else { "▼" }).clicked() {
                        toggle = Some(row);
                    }
                    let button =
                        Button::selectable(selected, RichText::new(label).size(13.)).truncate();
                    let mut response = ui.add(button);
                    if !tip.is_empty() {
                        response = response.on_hover_text(tip);
                    }
                    if response.clicked() {
                        match row {
                            Row::Module(_) => toggle = Some(row),
                            Row::Node(n) => select = Some(n),
                        }
                    }
                });
            }
        });
        if let Some(row) = toggle {
            if !self.collapsed.remove(&row) {
                self.collapsed.insert(row);
            }
            self.rebuild();
        }
        if let Some(i) = select {
            self.select(i);
        }
    }

    fn inspector(
        &mut self,
        ui: &mut Ui,
        c: Palette,
        session: &mut Session,
        ready: bool,
    ) -> Option<Oid> {
        ui.label(c.caption("OBJECT DETAILS"));
        let Some(i) = self.selected else {
            ui.weak("Select an object to view its details.");
            return None;
        };
        let item = &self.catalog.entries()[i];
        ui.heading(&item.name);
        let details = self.catalog.details(&item.oid);
        let col = if ui.available_width() > 420. {
            104.
        } else {
            86.
        };
        let value_width = (ui.available_width() - col - 12.).max(120.);
        Grid::new("MIB details")
            .min_col_width(col)
            .max_col_width(value_width)
            .show(ui, |ui| {
                ui.weak("Module");
                ui.monospace(&item.module);
                ui.end_row();
                ui.weak("Object OID");
                ui.colored_label(c.blue, RichText::new(item.oid.to_string()).monospace());
                ui.end_row();
                if let Some(details) = &details {
                    for (k, v) in [
                        ("Syntax", &details.syntax[..]),
                        ("Units", details.units),
                        ("Display hint", details.hint),
                        ("Access", &details.access.to_string()),
                    ] {
                        if !v.is_empty() {
                            ui.weak(k);
                            ui.monospace(preview(v.to_owned(), 512));
                            ui.end_row();
                        }
                    }
                    ui.weak("Description");
                    ui.label(preview(details.description.to_owned(), 8192));
                    ui.end_row();
                    if !details.choices.is_empty() {
                        ui.weak("Values");
                        let mut choices = String::new();
                        for (label, n) in &details.choices {
                            if !choices.is_empty() {
                                choices.push_str(", ");
                            }
                            let _ = write!(choices, "{label} ({n})");
                            if choices.len() > 8192 {
                                break;
                            }
                        }
                        ui.label(preview(choices, 8192));
                        ui.end_row();
                    }
                }
            });
        let Some(details) = details else {
            ui.label(item.kind.to_string());
            notification_details(ui, &self.catalog, &item.oid);
            return None;
        };
        let scalar = item.kind == Kind::Scalar;
        if !(scalar || item.kind == Kind::Column) || !details.readable() {
            ui.weak("Select a readable scalar or table column.");
            return None;
        }
        ui.separator();
        ui.label(c.caption(if scalar {
            "SCALAR INSTANCE"
        } else {
            "COLUMN INDEX"
        }));
        ui.horizontal(|ui| {
            ui.add_sized([col, 26.], Label::new("Instance"));
            if ui
                .add_enabled(
                    !scalar,
                    TextEdit::singleline(&mut self.instance)
                        .desired_width(if scalar { 55. } else { 110. })
                        .hint_text("Index suffix")
                        .char_limit(1408),
                )
                .changed()
            {
                self.sequence = None;
            }
            if scalar && ui.available_width() > 142. {
                ui.weak("Scalars use instance 0.");
            }
        });
        let suffix = self.instance.trim().trim_start_matches('.');
        if suffix.is_empty() {
            ui.weak("Enter the row index as decimal arcs, e.g. 3 or 1.4.");
            return None;
        }
        let Ok(oid) = parse_oid(&format!("{}.{suffix}", item.oid)) else {
            ui.colored_label(c.error, "Invalid instance suffix.");
            return None;
        };
        ui.horizontal_wrapped(|ui| {
            ui.add_sized([col, 26.], Label::new("Request OID"));
            ui.colored_label(c.blue, RichText::new(oid.to_string()).monospace());
        });
        let mut watch = None;
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(ready, c.primary("Read")).clicked() {
                session.error = session
                    .request(Operation::Get, vec![oid.clone()], 0, 1, 1)
                    .err();
                self.sequence = session.error.is_none().then_some(session.sequence);
            }
            if ui.button("Add to watch").clicked() {
                watch = Some(oid.clone());
            }
        });
        if Some(session.sequence) == self.sequence
            && let Some(result) = session.results.first().filter(|r| r.oid == oid)
        {
            ui.add_space(8.);
            ui.colored_label(
                if result.value.is_exception() {
                    c.warn
                } else {
                    c.accent
                },
                RichText::new(preview(self.catalog.display(&oid, &result.value), 4096)).size(22.),
            );
            ui.weak(format!(
                "{}   /   {}   ·   {}",
                type_name(&result.value),
                latency(session.elapsed),
                session.observed.as_deref().unwrap_or("—")
            ));
            if !result.value.is_exception() {
                ui.monospace(format!("Raw value   {}", raw_value(&result.value)));
            }
        }
        watch
    }
}

impl View {
    pub(super) fn browser(&mut self, ui: &mut Ui, c: Palette) {
        let ready = self.ready();
        let browser = &mut self.browser;
        ui.horizontal(|ui| {
            ui.heading("MIB browser");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(!browser.loading(), Button::new("Load MIBs"))
                    .on_hover_text(
                        "Select all modules and dependencies together to replace this catalog.",
                    )
                    .clicked()
                    && let Some(paths) = rfd::FileDialog::new().pick_files()
                {
                    browser.load(paths);
                }
            });
        });
        if browser.loading() {
            ui.weak("Loading local MIBs…");
        }
        if let Some(error) = &browser.error {
            ui.colored_label(c.error, error);
        }
        if browser.catalog.entries().is_empty() {
            ui.weak("Load local MIB files and their imports together to browse objects.");
            ui.add_space(8.);
            if ui.button("Use a numeric OID in Requests").clicked() {
                self.tab = Tab::Requests;
            }
            return;
        }
        ui.weak(count_label(
            browser.catalog.entries().len(),
            "named node",
            "named nodes",
        ));
        ui.add_space(8.);
        let left = if ui.available_width() < 690. {
            220.
        } else {
            324.
        };
        let mut watch = None;
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(left, ui.available_height()),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(left);
                    browser.tree(ui, c);
                },
            );
            ui.separator();
            ui.vertical(|ui| {
                ScrollArea::vertical()
                    .id_salt(("MIB details", browser.selected))
                    .show(ui, |ui| {
                        watch = browser.inspector(ui, c, &mut self.session, ready);
                    });
            });
        });
        if let Some(oid) = watch {
            self.add_watch(oid);
        }
    }
}
