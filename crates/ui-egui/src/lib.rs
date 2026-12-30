//! Native protocol tester. IEC 61850 network and persistence commands are
//! submitted to the same engine worker used by the optional MCP endpoint.
mod about;
mod bacnet;
mod controls;
mod ethernetip;
mod goose;
mod modbus;
mod model;
mod mqtt;
mod navigation;
mod panels;
mod profinet;
mod reports;
mod scl;
mod snmp;
mod theme;

use egui::{CentralPanel, Frame, Panel, Ui};
use egui_phosphor::regular as icon;
use engine::{Command, Point, Profile, Reply, Sample, Session, Snapshot};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, TryRecvError},
    time::Duration,
};
use theme::{Palette, icon_button};

/// Version embedded in the desktop executable and displayed in About.
pub const BUILD_VERSION: &str = env!("EPT_BUILD_VERSION");

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Layout {
    dark: bool,
    explorer: bool,
    inspector: bool,
    activity: bool,
    watch: bool,
    profile: String,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            dark: true,
            explorer: true,
            inspector: true,
            activity: true,
            watch: false,
            profile: String::new(),
        }
    }
}

#[derive(Default, PartialEq, Clone, Copy)]
enum LogTab {
    #[default]
    Activity,
    Errors,
    Mcp,
}

struct Pending {
    cmd: Command,
    generation: u64,
    reply: Receiver<Result<Reply, String>>,
}

#[derive(Default)]
struct Dialogs {
    palette: Option<String>,
    focus_search: bool,
    focus_palette: bool,
    editor: Option<Profile>,
    delete: Option<Profile>,
    about: bool,
    about_icon: Option<egui::TextureHandle>,
    report: Option<(u64, u64)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Workspace {
    Mms,
    Goose,
    Scl,
    Reports,
}

pub struct Workbench {
    rail: navigation::Rail,
    bacnet: bacnet::View,
    ethernetip: ethernetip::View,
    mqtt: mqtt::View,
    profinet: profinet::View,
    snmp: snmp::View,
    modbus: modbus::View,
    workspace: Workspace,
    scl: scl::View,
    reports: engine::reports::Snapshot,
    session: Session,
    goose: goose::View,
    snapshot: Snapshot,
    dir: PathBuf,
    server: Option<mcp::Server>,
    layout: Layout,
    colors: Palette,
    dialogs: Dialogs,
    log_tab: LogTab,
    pending: Vec<Pending>,
    model: model::Model,
    point: Point,
    result: Option<Sample>,
    notice: Option<Result<String, String>>,
}

impl Workbench {
    pub fn new(cc: &eframe::CreationContext<'_>, session: Session, dir: PathBuf) -> Self {
        let layout: Layout = cc
            .storage
            .and_then(|s| eframe::get_value(s, "layout"))
            .unwrap_or_default();
        let colors = Palette::new(layout.dark);
        theme::install_fonts(&cc.egui_ctx);
        colors.apply(&cc.egui_ctx, layout.dark);
        Self {
            snapshot: session.snapshot(),
            rail: Default::default(),
            bacnet: Default::default(),
            ethernetip: Default::default(),
            mqtt: Default::default(),
            profinet: Default::default(),
            snmp: Default::default(),
            modbus: Default::default(),
            workspace: Workspace::Mms,
            scl: scl::View::default(),
            reports: Default::default(),
            goose: goose::View::default(),
            session,
            dir,
            layout,
            colors,
            server: None,
            log_tab: LogTab::Activity,
            pending: vec![],
            dialogs: Dialogs::default(),
            model: model::Model::default(),
            point: Point {
                reference: String::new(),
                fc: "MX".into(),
            },
            result: None,
            notice: None,
        }
    }

    fn profile(&self) -> Option<&Profile> {
        self.snapshot
            .profiles
            .iter()
            .find(|p| p.id == self.layout.profile)
    }

    fn select_point(&mut self, point: Point) {
        self.point = point;
        self.result = None;
        self.layout.inspector = true;
    }

    fn send(&mut self, cmd: Command) {
        self.notice = None;
        self.pending.push(Pending {
            generation: self.snapshot.generation,
            reply: self.session.submit(cmd.clone()),
            cmd,
        });
    }

    fn busy(&self) -> bool {
        !self.pending.is_empty() || (self.snapshot.active.is_some() && !self.snapshot.connected)
    }

    fn refresh(&mut self) {
        let snapshot = self.session.snapshot();
        let changed = self.snapshot.generation != snapshot.generation;
        if changed {
            self.model = model::Model::default();
            self.result = None;
            self.point.reference.clear();
        }
        self.snapshot = snapshot;
        if let Some(id) = &self.snapshot.active {
            self.layout.profile.clone_from(id);
        } else if self.profile().is_none() {
            self.layout.profile = self
                .snapshot
                .profiles
                .first()
                .map(|p| p.id.clone())
                .unwrap_or_default();
        }
        let pending = std::mem::take(&mut self.pending);
        for request in pending {
            let response = match request.reply.try_recv() {
                Ok(reply) => reply,
                Err(TryRecvError::Empty) => {
                    self.pending.push(request);
                    continue;
                }
                Err(TryRecvError::Disconnected) => Err("Session unavailable".into()),
            };
            let current = request.generation == self.snapshot.generation;
            match (request.cmd, response) {
                (_, Err(error)) => self.notice = Some(Err(error)),
                (Command::Save(profile), _) => {
                    let fresh = self.session.snapshot();
                    if let Some(saved) = fresh.profiles.iter().find(|p| {
                        p.id == profile.id
                            || (profile.id.is_empty() && p.name == profile.name.trim())
                    }) {
                        self.layout.profile.clone_from(&saved.id);
                    }
                    self.snapshot = fresh;
                    self.dialogs.editor = None;
                }
                (Command::Browse { domain, .. }, Ok(Reply::Page { names, more })) if current => {
                    self.model.extend(domain, names, more)
                }
                (_, Ok(Reply::Sample(sample))) if current && sample.point == self.point => {
                    self.result = Some(sample)
                }
                (Command::ReportStop, Ok(_)) => {
                    self.notice =
                        Some(Ok("Monitoring stopped. Block disabled and released.".into()));
                }
                (Command::WatchAdd(_), _) => self.layout.watch = true,
                _ => {}
            }
        }
        if changed && self.snapshot.connected {
            self.browse(None, None);
        }
    }
}

impl eframe::App for Workbench {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, "layout", &self.layout);
    }

    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.refresh();
        self.refresh_goose();
        self.modbus.refresh();
        self.bacnet.session.refresh();
        self.ethernetip.session.tick();
        self.mqtt.refresh();
        self.profinet.refresh();
        self.snmp.refresh();
        self.refresh_scl();
        self.reports = self.session.reports();
        ctx.request_repaint_after(Duration::from_millis(
            if self.busy()
                || self.goose.pending.is_some()
                || self.mqtt.active()
                || self.profinet.active()
                || self.snmp.updating()
                || self.modbus.updating()
                || self.bacnet.updating()
                || self.ethernetip.updating()
            {
                50
            } else {
                250
            },
        ));
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.protocol_rail(ui);
        match self.rail.selected {
            navigation::Protocol::Snmp => self.snmp.panels(ui, self.colors, &self.dir),
            navigation::Protocol::Profinet => self.profinet.panels(ui, self.colors),
            navigation::Protocol::Mqtt => self.mqtt.panels(ui, self.colors),
            navigation::Protocol::EthernetIp => self.ethernetip.panels(ui, self.colors),
            navigation::Protocol::Bacnet => self.bacnet.panels(ui, self.colors),
            navigation::Protocol::Modbus => self.modbus.panels(ui, self.colors, self.dialogs.about),
            navigation::Protocol::Iec => self.iec_panels(ui),
        }
        self.modals(ui.ctx());
    }
}

impl Workbench {
    fn iec_panels(&mut self, ui: &mut Ui) {
        let colors = self.colors;
        self.shortcuts(ui.ctx());
        Panel::top("menus")
            .frame(colors.panel(10, 3))
            .show(ui, |ui| self.menus(ui));
        Panel::top("toolbar")
            .frame(colors.panel(12, 9))
            .show(ui, |ui| self.toolbar(ui));
        Panel::bottom("status")
            .frame(colors.panel(12, 4))
            .show(ui, |ui| self.status(ui));
        if self.workspace == Workspace::Reports {
            self.report_panels(ui);
            return;
        }
        if self.workspace == Workspace::Scl {
            self.scl_panels(ui);
            return;
        }
        if self.layout.activity {
            let max = ui.available_height() * 0.46;
            Panel::bottom("activity")
                .resizable(true)
                .default_size(158.)
                .size_range(96.0..=max.max(96.))
                .frame(colors.panel(10, 4))
                .show(ui, |ui| self.activity(ui));
        }
        if self.workspace == Workspace::Goose {
            self.goose_panels(ui);
            return;
        }
        let width = ui.available_width();
        if self.layout.explorer {
            Panel::left("devices")
                .default_size(252.)
                .size_range(194.0..=(width * 0.33))
                .frame(colors.panel(12, 9))
                .show(ui, |ui| self.explorer(ui));
        }
        if self.layout.inspector {
            Panel::right("inspector")
                .default_size(294.)
                .size_range(240.0..=(width * 0.36))
                .frame(colors.panel(14, 9))
                .show(ui, |ui| self.inspector(ui));
        }
        CentralPanel::default()
            .frame(Frame::new().fill(colors.canvas).inner_margin(10))
            .show(ui, |ui| self.center(ui));
    }
}
