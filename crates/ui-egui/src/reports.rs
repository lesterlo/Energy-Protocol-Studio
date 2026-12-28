use super::{Workbench, Workspace};
use egui::{Button, CentralPanel, Frame, Panel, ScrollArea, Ui};
use engine::{
    Command,
    reports::{self, Block, Event},
};

fn optional(value: Option<impl ToString>) -> String {
    value.map_or_else(|| "—".into(), |v| v.to_string())
}

fn flags(bits: u32, labels: &[&str]) -> String {
    let values = labels
        .iter()
        .enumerate()
        .filter_map(|(i, name)| (bits & (1 << i) != 0).then_some(*name))
        .collect::<Vec<_>>();
    format!("0x{bits:X}  {}", values.join(", "))
}

impl Workbench {
    pub(super) fn report_toolbar(&mut self, ui: &mut Ui) {
        if !self.snapshot.connected {
            if ui.button("Open MMS").clicked() {
                self.workspace = Workspace::Mms;
            }
            ui.weak("Connect to a saved profile for live inspection.");
            return;
        }
        if ui
            .add_enabled(
                !self.busy(),
                Button::new(if self.reports.blocks.is_empty() {
                    "Discover blocks"
                } else {
                    "Refresh blocks"
                }),
            )
            .clicked()
        {
            self.send(Command::ReportDiscover);
        }
        if self.reports.active.is_some() {
            if ui
                .add_enabled(!self.busy(), self.colors.primary("Stop monitor"))
                .clicked()
            {
                self.send(Command::ReportStop);
            }
        } else if let Some(block) = &self.reports.inspected
            && ui
                .add_enabled(
                    !self.busy() && block.unavailable.is_none(),
                    self.colors.primary("Review start…"),
                )
                .clicked()
        {
            self.dialogs.report = Some((self.snapshot.generation, self.reports.inspection_id));
        }
        if self.busy() {
            ui.spinner();
        }
        ui.colored_label(self.colors.accent, &self.reports.state);
        if let Some(profile) = self.profile() {
            ui.add(egui::Label::new(&profile.name).truncate())
                .on_hover_text(format!("{}:{}", profile.host, profile.port));
        }
    }

    pub(super) fn report_panels(&mut self, ui: &mut Ui) {
        let c = self.colors;
        Panel::left("report blocks")
            .default_size(350.)
            .size_range(350.0..=(ui.available_width() * 0.39).max(350.))
            .frame(c.panel(12, 9))
            .show(ui, |ui| {
                ui.label(c.caption("LIVE REPORT BLOCKS"));
                let mut inspect = None;
                ScrollArea::vertical()
                    .max_height(ui.available_height() * 0.48)
                    .id_salt("blocks")
                    .show_rows(ui, 26., self.reports.blocks.len(), |ui, range| {
                        for reference in &self.reports.blocks[range] {
                            let selected = self
                                .reports
                                .inspected
                                .as_ref()
                                .or(self.reports.active_block.as_ref())
                                .is_some_and(|b| b.reference == *reference);
                            let button = Button::selectable(selected, reference).truncate();
                            if ui
                                .add_enabled(!self.busy(), button)
                                .on_hover_text(reference)
                                .clicked()
                            {
                                inspect = Some(reference.clone());
                            }
                        }
                    });
                if let Some(reference) = inspect {
                    self.send(Command::ReportInspect(reference));
                }
                if let Some(block) = self
                    .reports
                    .inspected
                    .as_ref()
                    .or(self.reports.active_block.as_ref())
                {
                    ui.separator();
                    ui.label(c.caption("LIVE DATASET DIRECTORY"));
                    ScrollArea::vertical()
                        .id_salt(("directory", self.reports.inspection_id))
                        .show_rows(ui, 22., block.members.len(), |ui, range| {
                            for index in range {
                                let name = &block.members[index];
                                let text = egui::RichText::new(format!("[{index}]   {name}"))
                                    .monospace()
                                    .color(c.blue);
                                ui.add(egui::Label::new(text).truncate())
                                    .on_hover_text(name);
                            }
                        });
                }
            });
        CentralPanel::default()
            .frame(Frame::new().fill(c.canvas).inner_margin(14))
            .show(ui, |ui| {
                if let Some(active) = &self.reports.active {
                    ui.colored_label(c.accent, format!("Monitoring    {active}"));
                }
                if let Some(message) = &self.reports.warning {
                    ui.colored_label(c.error, message);
                }
                if let Some(block) = self
                    .reports
                    .inspected
                    .as_ref()
                    .or(self.reports.active_block.as_ref())
                {
                    if self.reports.inspected.is_none() {
                        ui.weak("Verified at start");
                    }
                    ScrollArea::vertical()
                        .max_height(ui.available_height() * 0.55)
                        .id_salt("block info")
                        .show(ui, |ui| self.block_details(ui, block));
                } else {
                    ui.heading("Report inspection");
                    ui.weak("Discover blocks, then select one to read its live settings.");
                    ui.weak("No SCL file is required.");
                }
                ui.separator();
                self.report_history(ui);
            });
    }

    fn block_details(&self, ui: &mut Ui, b: &Block) {
        let kind = if b.buffered { "BRCB" } else { "URCB" };
        ui.heading(format!("{kind}   /   {}", b.reference));
        if let Some(reason) = &b.unavailable
            && self.reports.active.as_ref() != Some(&b.reference)
        {
            ui.colored_label(self.colors.warn, reason);
        }
        ui.monospace(format!("RptID {}   /   confRev {}", b.rpt_id, b.conf_rev));
        ui.monospace(format!("Dataset {}", b.dataset));
        let owner = b
            .owner
            .as_deref()
            .map(|s| if s.is_empty() { "Free" } else { s })
            .unwrap_or("—");
        let reservation = if b.buffered {
            format!("ResvTms {} s", optional(b.resv_tms))
        } else {
            format!("Resv {}", optional(b.reserved))
        };
        ui.label(format!(
            "Enabled {}    /    {reservation}    /    Owner {owner}",
            b.enabled
        ));
        if b.buffered {
            ui.label(format!(
                "Entry ID {}    /    Entry time {} ms UTC",
                optional(b.entry_id.as_ref()),
                optional(b.entry_time_ms)
            ));
        }
        ui.label(format!(
            "Buffer {} ms    /    Integrity {} ms",
            b.buf_ms, b.integrity_ms
        ));
        ui.label(format!(
            "Triggers    {}",
            flags(
                b.triggers,
                &["Data change", "Quality", "Update", "Integrity", "GI"]
            )
        ));
        ui.label(format!(
            "Options    {}",
            flags(
                b.options,
                &[
                    "Sequence",
                    "Time",
                    "Reason",
                    "Dataset",
                    "Reference",
                    "Overflow",
                    "Entry ID",
                    "Revision"
                ]
            )
        ));
        let scl = self.session.scl().snapshot();
        if scl.catalog.is_some() {
            let comparison = scl.compare(b);
            let color = if comparison.ends_with("match") {
                self.colors.accent
            } else {
                self.colors.warn
            };
            ui.colored_label(color, format!("{comparison}. Live settings take priority."));
        }
    }
}

impl Workbench {
    pub(super) fn confirm_report(&mut self, ctx: &egui::Context) {
        let Some((generation, inspection_id)) = self.dialogs.report.take() else {
            return;
        };
        let Some((b, p)) = self
            .reports
            .inspected
            .as_ref()
            .zip(self.profile())
            .filter(|(b, p)| {
                generation == self.snapshot.generation
                    && inspection_id == self.reports.inspection_id
                    && self.snapshot.active.as_ref() == Some(&p.id)
                    && self.snapshot.connected
                    && b.unavailable.is_none()
                    && self.reports.active.is_none()
            })
        else {
            self.notice = Some(Err(
                "Connection or inspection expired. Inspect the block again.".into(),
            ));
            return;
        };
        let mut cancel = false;
        let mut confirm = false;
        let modal = egui::Modal::new(egui::Id::unique("report consent")).show(ctx, |ui| {
            ui.set_width(540.);
            ui.heading("Start monitoring this connection?");
            ScrollArea::vertical().max_height(385.).show(ui, |ui| {
                self.report_summary(ui, b, p);
            });
            ui.separator();
            ui.horizontal(|ui| {
                cancel = ui.button("Cancel").clicked();
                confirm = ui
                    .add_enabled(!self.busy(), self.colors.primary("Reserve and start"))
                    .clicked();
            });
        });
        if !cancel && !modal.should_close() {
            if confirm {
                self.send(Command::ReportStart {
                    reference: b.reference.clone(),
                    inspection_id,
                });
            } else {
                self.dialogs.report = Some((generation, inspection_id));
            }
        }
    }

    fn report_summary(&self, ui: &mut Ui, b: &Block, p: &engine::Profile) {
        ui.label(format!("Profile    {}", p.name));
        ui.monospace(format!("Host    {}    /    Port {}", p.host, p.port));
        ui.monospace(format!("Block    {}", b.reference));
        ui.monospace(format!("Live dataset    {}", b.dataset));
        let scl = self.session.scl().snapshot();
        if let Some(ap) = scl.access_point() {
            ui.label(format!(
                "SCL hint    {} / {}    •    {}",
                ap.ied,
                ap.name,
                scl.compare(b)
            ));
        }
        ui.separator();
        if b.buffered {
            ui.label(
                "Reserve the BRCB with ResvTms = 30 s, verify ownership, then set RptEna = true.",
            );
            ui.colored_label(
                self.colors.warn,
                "Buffered entries may arrive immediately. No replay is requested.",
            );
        } else {
            ui.label(
                "Reserve the URCB with Resv = true, verify ownership, then set RptEna = true.",
            );
        }
        let release = if b.buffered {
            "ResvTms = 0"
        } else {
            "Resv = false"
        };
        ui.label(format!("On Stop or disconnect, set RptEna = false and release with {release} while ownership is verified."));
        ui.weak("No automatic restart. A lost connection may prevent cleanup.");
    }

    pub(super) fn export_reports(&mut self) {
        let events = self.session.report_events();
        if events.is_empty() {
            self.notice = Some(Err("No report events to export".into()));
        } else if let Some(path) = rfd::FileDialog::new()
            .add_filter("CSV", &["csv"])
            .set_file_name("reports.csv")
            .save_file()
        {
            self.notice = Some(
                reports::export_csv(&path, &events)
                    .map(|_| format!("Exported {} report events", events.len())),
            );
        }
    }

    fn report_history(&self, ui: &mut Ui) {
        let events = self.session.report_events();
        ui.horizontal(|ui| {
            ui.strong(format!("Report events    {}", events.len()));
            ui.weak(format!("{} local drops", self.reports.dropped));
            ui.weak(if self.snapshot.connected {
                &self.reports.state
            } else {
                "Disconnected"
            });
        });
        if events.is_empty() {
            ui.weak("Only incoming reports appear here. Omitted members have no new sample.");
            return;
        }
        ScrollArea::vertical()
            .id_salt("report events")
            .show(ui, |ui| {
                for (i, event) in events.iter().rev().enumerate() {
                    let overflow = if event.overflow == Some(true) {
                        "   •   Overflow"
                    } else {
                        ""
                    };
                    let title = format!(
                        "{}    #{}    {}{overflow}",
                        event.received,
                        optional(event.sequence),
                        event.reference
                    );
                    let color = if event.overflow == Some(true) || event.warning.is_some() {
                        self.colors.warn
                    } else {
                        self.colors.text
                    };
                    if i == 0 {
                        ui.colored_label(color, title);
                        self.event_details(ui, event);
                    } else {
                        egui::CollapsingHeader::new(egui::RichText::new(title).color(color))
                            .id_salt(event.id)
                            .show(ui, |ui| self.event_details(ui, event));
                    }
                }
            });
    }

    fn event_details(&self, ui: &mut Ui, e: &Event) {
        if let Some(warning) = &e.warning {
            ui.colored_label(self.colors.warn, warning);
        }
        let profile = self
            .snapshot
            .profiles
            .iter()
            .find(|p| p.id == e.profile_id)
            .map(|p| p.name.as_str())
            .unwrap_or(&e.profile_id);
        ui.weak(format!(
            "Profile {profile}   /   RptID {}   /   {}   /   confRev {}",
            e.rpt_id,
            optional(e.dataset.as_ref()),
            optional(e.conf_rev)
        ));
        ui.weak(format!(
            "Device {} ms UTC   /   Entry ID {}   /   Overflow {}",
            optional(e.timestamp_ms),
            optional(e.entry_id.as_ref()),
            optional(e.overflow)
        ));
        if e.sub_sequence.is_some() || e.more_segments.is_some() {
            ui.weak(format!(
                "Subsequence {}    /    More segments {}",
                optional(e.sub_sequence),
                optional(e.more_segments)
            ));
        }
        for member in &e.members {
            let label = member.name.as_deref().unwrap_or("—");
            let reason = member.reason.as_deref().unwrap_or("—");
            let response = ui.monospace(format!(
                "[{}]   {label}   {}    •    {reason}",
                member.index, member.value
            ));
            if let Some(r) = &member.data_ref {
                response.on_hover_text(format!("Reported DataRef   {r}"));
            }
        }
    }
}
