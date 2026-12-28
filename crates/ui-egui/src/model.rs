use super::*;
use egui::{Button, CollapsingHeader, RichText, ScrollArea, TextEdit};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Model {
    domains: BTreeMap<String, Domain>,
    after: Option<String>,
    current: Option<String>,
    search: String,
}

#[derive(Default)]
struct Domain {
    loaded: bool,
    after: Option<String>,
    names: Vec<String>,
    root: Branch,
}

#[derive(Default)]
struct Branch {
    children: BTreeMap<String, Branch>,
    point: Option<Point>,
}

impl Branch {
    fn insert(&mut self, point: Point) {
        let mut node = self;
        let (_, path) = point.reference.split_once('/').unwrap();
        let mut parts = path.split('.');
        for name in parts
            .next()
            .into_iter()
            .chain([point.fc.as_str()])
            .chain(parts)
        {
            node = node.children.entry(name.into()).or_default();
        }
        node.point = Some(point);
    }

    fn tree(
        &self,
        ui: &mut Ui,
        current: &Point,
        selected: &mut Option<Point>,
        filter: &str,
        depth: usize,
    ) {
        for (name, branch) in &self.children {
            if !filter.is_empty() {
                if let Some(p) = &branch.point
                    && format!("{} {}", p.reference, p.fc)
                        .to_lowercase()
                        .contains(filter)
                    && ui
                        .selectable_label(current == p, format!("{}  {}", p.fc, p.reference))
                        .clicked()
                {
                    *selected = Some(p.clone());
                }
                branch.tree(ui, current, selected, filter, depth + 1);
            } else if branch.children.is_empty() {
                if let Some(p) = &branch.point
                    && ui
                        .selectable_label(current == p, format!("{}  {name}", icon::DOT_OUTLINE))
                        .clicked()
                {
                    *selected = Some(p.clone());
                }
            } else {
                let response = CollapsingHeader::new(name)
                    .default_open(depth < 3)
                    .show(ui, |ui| {
                        branch.tree(ui, current, selected, filter, depth + 1)
                    });
                if response.header_response.clicked() && branch.point.is_some() {
                    selected.clone_from(&branch.point);
                }
            }
        }
    }
}

impl Model {
    pub fn is_empty(&self) -> bool {
        self.domains.is_empty()
    }
    pub fn extend(&mut self, domain: Option<String>, names: Vec<String>, more: bool) {
        let next = names.last().filter(|_| more).cloned();
        if let Some(id) = domain {
            let d = self.domains.entry(id.clone()).or_default();
            d.loaded = true;
            d.after = next;
            for name in names {
                if let Some(p) = Point::from_mms(&id, &name) {
                    d.root.insert(p);
                }
                d.names.push(name);
            }
            self.current = Some(id);
        } else {
            self.after = next;
            for name in names {
                self.domains.entry(name).or_default();
            }
        }
    }
}

impl Workbench {
    pub(super) fn browse(&mut self, domain: Option<String>, after: Option<String>) {
        self.send(Command::Browse { domain, after });
    }

    pub(super) fn explorer(&mut self, ui: &mut Ui) {
        let c = self.colors;
        ui.horizontal(|ui| {
            ui.strong(format!("{}   Device tree", icon::TREE_STRUCTURE));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        self.snapshot.connected && !self.busy(),
                        Button::new(icon::ARROWS_CLOCKWISE).frame_when_inactive(false),
                    )
                    .on_hover_text("Reload model")
                    .clicked()
                {
                    self.model = Model::default();
                    self.browse(None, None);
                }
            });
        });
        let response = ui.add(
            TextEdit::singleline(&mut self.model.search)
                .desired_width(f32::INFINITY)
                .hint_text(format!("{}   Search loaded points", icon::MAGNIFYING_GLASS)),
        );
        if std::mem::take(&mut self.dialogs.focus_search) {
            response.request_focus();
        }
        ui.add_space(4.);
        ui.label(c.caption("LOGICAL DEVICES"));
        if !self.snapshot.connected {
            ui.weak("Connect to browse this device.");
            return;
        }
        let mut open = None;
        let mut selected = None;
        ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let filter = self.model.search.to_lowercase();
                for (id, domain) in &self.model.domains {
                    ui.push_id(id, |ui| {
                        if ui
                            .selectable_label(
                                self.model.current.as_ref() == Some(id),
                                RichText::new(format!("{}  {id}", icon::CIRCUITRY)).color(c.blue),
                            )
                            .clicked()
                        {
                            self.model.current = Some(id.clone());
                            self.layout.watch = false;
                            if !domain.loaded {
                                open = Some((Some(id.clone()), None));
                            }
                        }
                        ui.indent("branch", |ui| {
                            domain.root.tree(ui, &self.point, &mut selected, &filter, 0);
                            if let Some(after) = &domain.after
                                && ui.link("Load more points").clicked()
                            {
                                open = Some((Some(id.clone()), Some(after.clone())));
                            }
                        });
                    });
                }
                if let Some(after) = &self.model.after
                    && ui.link("Load more devices").clicked()
                {
                    open = Some((None, Some(after.clone())));
                }
            });
        if let Some((domain, after)) = open
            && !self.busy()
        {
            self.browse(domain, after);
        }
        if let Some(point) = selected {
            self.select_point(point);
        }
    }

    pub(super) fn model_table(&mut self, ui: &mut Ui) {
        let mut open = None;
        let mut selected = None;
        let c = self.colors;
        if let Some(id) = &self.model.current
            && let Some(d) = self.model.domains.get(id)
            && d.loaded
        {
            ui.horizontal(|ui| {
                if ui.link("Logical devices").clicked() {
                    open = Some((None, None));
                }
                ui.weak(" / ");
                ui.strong(id);
                ui.weak(format!("{} names", d.names.len()));
                if d.after.is_some()
                    && ui
                        .add_enabled(!self.busy(), Button::new("Load more"))
                        .clicked()
                {
                    open = Some((Some(id.clone()), d.after.clone()));
                }
            });
            ui.label(c.caption("MMS NAME    /    SELECT A DATA ATTRIBUTE TO INSPECT"));
            ScrollArea::vertical()
                .id_salt(id)
                .show_rows(ui, 27., d.names.len(), |ui, rows| {
                    for raw in &d.names[rows] {
                        if let Some(p) = Point::from_mms(id, raw) {
                            if ui
                                .selectable_label(self.point == p, RichText::new(raw).monospace())
                                .clicked()
                            {
                                selected = Some(p);
                            }
                        } else {
                            ui.weak(raw);
                        }
                    }
                });
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.strong("Logical devices");
                if ui
                    .add_enabled(
                        !self.busy(),
                        Button::new(format!("{}  Browse", icon::ARROWS_CLOCKWISE)),
                    )
                    .clicked()
                {
                    self.model = Model::default();
                    self.browse(None, None);
                }
                if self.model.after.is_some()
                    && ui
                        .add_enabled(!self.busy(), Button::new("Load more"))
                        .clicked()
                {
                    self.browse(None, self.model.after.clone());
                }
            });
            ui.weak("Open a device to load its MMS names.");
            ScrollArea::vertical().show(ui, |ui| {
                for (id, d) in &self.model.domains {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !self.busy(),
                                Button::new(format!("{}   {id}", icon::CIRCUITRY)),
                            )
                            .clicked()
                        {
                            open = Some((Some(id.clone()), None));
                        }
                        if d.loaded {
                            ui.weak(format!("{} names loaded", d.names.len()));
                        }
                    });
                }
            });
        }
        if let Some((domain, after)) = open {
            self.model.current.clone_from(&domain);
            if let Some(id) = &domain
                && (!self.model.domains[id].loaded || after.is_some())
            {
                self.browse(domain, after);
            }
        }
        if let Some(p) = selected {
            self.select_point(p);
        }
    }
}
