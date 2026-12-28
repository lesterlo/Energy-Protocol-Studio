//! An offline workspace. Neither session data nor file choices enter app storage.
mod commissioning;
mod inspector;
mod mapping;
#[cfg(test)]
mod tests;

use crate::Palette;
use egui::{Align, Button, CentralPanel, Label, Panel, ScrollArea, Ui};
use engine::profinet::{Command, Fault, Fcs, Monitor, Snapshot, Source};
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, TryRecvError},
    thread::JoinHandle,
};

#[derive(Default)]
pub(super) struct View {
    monitor: Option<Monitor>,
    state: Snapshot,
    pending: Option<Receiver<Result<(), String>>>,
    export: Option<JoinHandle<Result<String, String>>>,
    notice: Option<Result<String, String>>,
    replay: bool,
    path: Option<PathBuf>,
    fcs: Fcs,
    inspector: inspector::Inspector,
    lab: commissioning::Lab,
}

impl Drop for View {
    fn drop(&mut self) {
        if let Some(job) = self.export.take() {
            let _ = job.join();
        }
    }
}

impl View {
    pub fn active(&self) -> bool {
        self.state.running || self.pending.is_some() || self.export.is_some()
    }

    fn send(&mut self, command: Command) {
        if self.pending.is_some() {
            return;
        }
        if self.monitor.is_none() {
            match Monitor::new() {
                Ok(monitor) => self.monitor = Some(monitor),
                Err(error) => {
                    self.notice = Some(Err(error));
                    return;
                }
            }
        }
        self.notice = None;
        self.pending = Some(self.monitor.as_ref().unwrap().submit(command));
    }

    pub fn refresh(&mut self) {
        if self.export.as_ref().is_some_and(JoinHandle::is_finished) {
            self.notice = Some(
                self.export
                    .take()
                    .unwrap()
                    .join()
                    .unwrap_or_else(|_| Err("Export worker stopped".into())),
            );
        }
        if self.pending.is_none() && (!self.state.running || self.state.paused) {
            return;
        }
        if let Some(rx) = self.pending.take() {
            match rx.try_recv() {
                Ok(Ok(())) => (),
                Ok(Err(error)) => self.notice = Some(Err(error)),
                Err(TryRecvError::Empty) => self.pending = Some(rx),
                Err(TryRecvError::Disconnected) => {
                    self.notice = Some(Err("Monitor unavailable".into()))
                }
            }
        }
        if let Some(monitor) = &self.monitor {
            let next = monitor.snapshot();
            if next.session != self.state.session {
                self.inspector = Default::default();
                self.lab = Default::default();
            }
            if !next.running
                && !next.eof
                && matches!(next.source, Some(Source::Replay(_)))
                && (next.session != self.state.session || self.state.running)
                && let Some(event) = next.events.back().filter(|e| e.error)
            {
                self.notice = Some(Err(format!("Replay stopped. {}", event.message)));
            }
            self.state = next;
        }
    }

    pub fn panels(&mut self, ui: &mut Ui, c: Palette) {
        Panel::top("PROFINET status")
            .frame(c.panel(14, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("PROFINET");
                    ui.separator();
                    let source = match &self.state.source {
                        Some(Source::Lab) => "Lab",
                        Some(Source::Replay(_)) => "Replay",
                        None if self.replay => "Replay",
                        None => "Lab",
                    };
                    let phase = if self.state.eof {
                        "End of file"
                    } else if self.state.paused {
                        "Paused"
                    } else if self.state.running {
                        "Running"
                    } else if self.state.source.is_some() {
                        "Stopped"
                    } else {
                        "Idle"
                    };
                    ui.colored_label(
                        if self.state.running {
                            c.accent
                        } else {
                            c.quiet
                        },
                        format!("{source}    /    {phase}"),
                    );
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        ui.weak("Offline    /    No transmission");
                    });
                });
                if let Some(message) = &self.notice {
                    let dismiss = ui
                        .horizontal(|ui| {
                            let dismiss = ui.small_button("Dismiss").clicked();
                            let (s, color) = match message {
                                Ok(s) => (s, c.accent),
                                Err(e) => (e, c.error),
                            };
                            ui.add(Label::new(egui::RichText::new(s).color(color)).truncate())
                                .on_hover_text(s);
                            dismiss
                        })
                        .inner;
                    if dismiss {
                        self.notice = None;
                    }
                }
            });
        let width = if ui.available_width() < 1050. {
            293.
        } else {
            344.
        };
        Panel::left("PROFINET source")
            .exact_size(width)
            .resizable(false)
            .frame(c.panel(14, 12))
            .show(ui, |ui| {
                ScrollArea::vertical().show(ui, |ui| {
                    ui.add_enabled_ui(self.pending.is_none(), |ui| self.sidebar(ui, c));
                });
            });
        CentralPanel::default()
            .frame(egui::Frame::new().fill(c.canvas).inner_margin(14))
            .show(ui, |ui| {
                if let Some(action) = self.inspector.show(
                    ui,
                    c,
                    &self.state,
                    self.pending.is_none(),
                    self.export.is_none(),
                ) {
                    match action {
                        inspector::Action::Command(command) => self.send(command),
                        inspector::Action::Export(csv) => self.save(csv),
                    }
                }
            });
        self.lab.dialog(ui.ctx(), c);
    }

    fn sidebar(&mut self, ui: &mut Ui, c: Palette) {
        ui.label(c.caption("SOURCE"));
        ui.separator();
        let running = self.state.running;
        ui.add_enabled_ui(!running, |ui| {
            for (replay, title) in [
                (false, "Lab     ·    In memory"),
                (true, "Replay     ·    Local PCAP"),
            ] {
                if ui
                    .add_sized(
                        [ui.available_width(), 28.],
                        Button::selectable(self.replay == replay, title),
                    )
                    .clicked()
                {
                    self.replay = replay;
                }
            }
        });
        for (name, reason) in [
            (
                "Direct IO",
                "Requires an approved isolated link and validated controller.",
            ),
            (
                "Passive",
                "Requires an approved interface and verified receive-only capture.",
            ),
            (
                "Commission",
                "Requires separate authorization and verified device readback.",
            ),
        ] {
            ui.add_enabled(false, Button::new(format!("{name}    ·    Unavailable")))
                .on_disabled_hover_text(reason);
        }
        ui.weak("Live operation requires hardware validation and approval.");
        ui.separator();
        if self.replay {
            ui.label(c.caption("CLASSIC ETHERNET PCAP"));
            ui.add_enabled_ui(!running, |ui| {
                if ui.button("Choose file…").clicked()
                    && let Some(file) = rfd::FileDialog::new()
                        .add_filter("Classic PCAP", &["pcap", "cap"])
                        .pick_file()
                {
                    self.path = Some(file);
                    self.fcs = Fcs::Unknown;
                }
                if let Some(path) = &self.path {
                    ui.add(Label::new(path.display().to_string()).truncate())
                        .on_hover_text(path.display().to_string());
                }
                egui::ComboBox::from_label("FCS")
                    .selected_text(format!("{:?}", self.fcs))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.fcs, Fcs::Unknown, "Unknown / metadata");
                        ui.selectable_value(&mut self.fcs, Fcs::Stripped, "Stripped");
                        ui.selectable_value(&mut self.fcs, Fcs::Included, "Included (4 bytes)");
                    });
                ui.weak("Unknown FCS keeps frames raw unless the file specifies it.");
            });
        } else {
            ui.label(c.caption("DEMO METER"));
            if running {
                let summary = self.lab.meter_summary();
                ui.add(Label::new(&summary).truncate())
                    .on_hover_text(summary);
            }
            ui.label("1 module    /    3 inputs");
            ui.weak("16 ms cycle   ·   512 ticks");
            ui.weak("Return status only");
        }
        ui.horizontal_wrapped(|ui| {
            if running {
                if ui
                    .button(if self.state.paused { "Resume" } else { "Pause" })
                    .clicked()
                {
                    self.send(Command::Pause(!self.state.paused));
                }
                if ui.button("Stop").clicked() {
                    self.send(Command::Stop);
                }
            } else if self.replay {
                if ui
                    .add_enabled(self.path.is_some(), c.primary("Start replay"))
                    .clicked()
                    && let Some(path) = &self.path
                {
                    self.send(Command::Replay(path.clone(), self.fcs));
                }
            } else if ui.add(c.primary("Start lab")).clicked() {
                self.send(Command::Lab);
            }
            if ui
                .add_enabled(
                    !running && self.state.source.is_some(),
                    Button::new("Reset"),
                )
                .on_disabled_hover_text("Stop before resetting the session")
                .on_hover_text("Clear session history, mappings and virtual devices")
                .clicked()
            {
                self.send(Command::Reset);
            }
        });
        if running {
            ui.weak("Pause for matching CSV and PCAP exports.");
        }
        if running && !self.replay {
            ui.add_space(4.);
            ui.label(c.caption("SIMULATE"));
            ui.horizontal_wrapped(|ui| {
                for (fault, label) in [
                    (Fault::InvalidQuality, "Bad quality"),
                    (Fault::BadIops, "Bad IOPS"),
                    (Fault::InvalidApdu, "Bad APDU"),
                    (Fault::Interrupted, "Pause input"),
                    (Fault::Skip, "Skip cycle"),
                    (Fault::Normal, "Restore"),
                ] {
                    if ui
                        .add_enabled(
                            !self.state.paused,
                            Button::selectable(self.state.fault == fault, label),
                        )
                        .clicked()
                    {
                        self.send(Command::Fault(fault));
                    }
                }
            });
            if ui.button("Virtual commissioning…").clicked() {
                self.lab.open();
            }
        }
    }

    fn save(&mut self, csv: bool) {
        let ext = if csv { "csv" } else { "pcap" };
        let Some(path) = rfd::FileDialog::new()
            .set_file_name(format!("profinet.{ext}"))
            .save_file()
        else {
            return;
        };
        self.save_to(csv, path);
    }

    fn save_to(&mut self, csv: bool, path: PathBuf) {
        // Export exactly what the user was inspecting when opening the dialog.
        let snapshot = self.state.clone();
        match std::thread::Builder::new()
            .name("profinet-export".into())
            .spawn(move || {
                if csv {
                    snapshot.export_csv(&path)?;
                } else {
                    snapshot.export_pcap(&path)?;
                }
                Ok(format!("Saved {}", path.display()))
            }) {
            Ok(job) => self.export = Some(job),
            Err(error) => self.notice = Some(Err(error.to_string())),
        }
    }
}
