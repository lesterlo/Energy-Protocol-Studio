use super::*;
use engine::snmp::{
    SecurityLevel,
    alarms::{Alarms, Occurrence, Outcome, Record, Revision, Severity, Snapshot},
    listener::Reply,
};

pub(super) const MIB_HINT: &str = "Load the device MIB in MIB Browser before receiving notifications to recognize supported alarms.";

#[derive(Default)]
pub(super) struct AlarmView {
    pub alarms: Alarms,
    pub history: bool,
    pub interrupted: bool,
    pub active_id: Option<u64>,
    pub record_id: Option<u64>,
}

fn color(c: Palette, severity: Severity) -> egui::Color32 {
    match severity {
        Severity::Critical => c.error,
        Severity::Major | Severity::Minor | Severity::Warning => c.warn,
        Severity::Information => c.blue,
    }
}

fn condition(s: &Snapshot) -> String {
    if s.message.is_empty() {
        match s.revision {
            Revision::Sequence { code, .. } => format!("Code {code}"),
            Revision::Uptime { .. } => s.resource.clone(),
        }
    } else {
        s.message.clone()
    }
}

pub(super) fn protocol(reply: Reply) -> &'static str {
    match reply {
        Reply::Trap => "—",
        Reply::Sent => "Sent",
        Reply::TooBig => "tooBig",
        Reply::Suppressed => "Suppressed",
        Reply::Failed => "Send failed",
    }
}

fn delivery(ui: &mut Ui, c: Palette, reply: Reply, ack: Option<bool>) {
    ui.horizontal_wrapped(|ui| {
        if reply == Reply::Trap {
            ui.weak("Trap    /    No response required");
        } else {
            ui.colored_label(
                if reply == Reply::Sent {
                    c.accent
                } else {
                    c.error
                },
                format!("Inform reply    /    {}", protocol(reply)),
            );
        }
        if let Some(ack) = ack {
            ui.separator();
            ui.label(if ack {
                "Local ACK    /    Acknowledged"
            } else {
                "Local ACK    /    Unacknowledged"
            });
        }
    });
}

impl AlarmView {
    pub fn header(&mut self, ui: &mut Ui, c: Palette, rejected: u64) {
        let count = self.alarms.active().len();
        let pending = self.alarms.unacknowledged();
        let n = &self.alarms.counters;
        ui.horizontal_wrapped(|ui| {
            ui.heading("Alarms");
            ui.selectable_value(&mut self.history, false, "Active");
            ui.selectable_value(&mut self.history, true, "History");
            ui.label(format!("{count} active"));
            ui.colored_label(
                if pending == 0 { c.quiet } else { c.error },
                format!("{pending} unacknowledged"),
            );
            if ui.available_width() > 143. {
                ui.weak(format!("{} acknowledged", count - pending));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.weak(format!("{} received   ·   {rejected} rejected   ·   {} dropped   ·   {} evicted", n.received, n.dropped, n.evicted))
                .on_hover_text("Rejected counts the current listener run. History retains up to 1,000 events or 16 MiB. Evicting history preserves active alarms.");
            if count > 0 { ui.separator(); }
            for (severity, number) in Severity::ALL.into_iter().zip(self.alarms.severities()) {
                if number > 0 {
                    ui.colored_label(color(c, severity), format!("{} {number}", severity.label()));
                }
            }
        });
        if self.interrupted {
            ui.colored_label(
                c.warn,
                "Listening was interrupted. Retained alarms may be incomplete.",
            );
        }
        if n.incomplete() {
            ui.colored_label(c.warn, format!(
                "State may be incomplete    ·    {} dropped    ·    {} sequence gaps    ·    {} over active limit    ·    {} closed IDs expired",
                n.dropped, n.gaps, n.overloaded, n.forgotten));
        }
        ui.separator();
    }

    pub fn show(&mut self, ui: &mut Ui, c: Palette, catalog: &Catalog) {
        ui.push_id(self.history, |ui| {
            if self.history {
                self.events(ui, c, catalog);
            } else {
                self.active(ui, c, catalog);
            }
        });
    }

    fn active(&mut self, ui: &mut Ui, c: Palette, catalog: &Catalog) {
        let active = self.alarms.active();
        if active.is_empty() {
            self.active_id = None;
            ui.weak("No active alarms. Open History to inspect received notifications.");
            return;
        }
        let index = active
            .iter()
            .position(|a| Some(a.number) == self.active_id)
            .unwrap_or(0);
        let columns = [
            ("SEVERITY", 0.17),
            ("CONDITION", 0.31),
            ("LAST UTC", 0.19),
            ("COUNT", 0.11),
            ("LOCAL ACK", 0.22),
        ];
        let selected = table(ui, c, columns, active.len(), Some(index), |i| {
            let a = &active[i];
            let s = &a.latest;
            [
                (s.severity.label().into(), color(c, s.severity)),
                (condition(s), c.text),
                (clock(&s.timestamp).into(), c.quiet),
                (a.count.to_string(), c.text),
                if a.acknowledged {
                    ("Acknowledged".into(), c.accent)
                } else {
                    ("Pending".into(), c.warn)
                },
            ]
        })
        .unwrap_or(index);
        let a = &active[selected];
        let number = a.number;
        self.active_id = Some(number);
        let s = &a.latest;
        let mut acknowledge = false;
        ui.separator();
        ui.push_id(number, |ui| {
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 245.).max(85.);
                ui.allocate_ui(egui::vec2(width, 26.), |ui| {
                    ui.add(Label::new(RichText::new(condition(s)).heading()).truncate())
                        .on_hover_text(condition(s));
                });
                ui.colored_label(color(c, s.severity), s.severity.label());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let title = if a.acknowledged {
                        "Acknowledged"
                    } else {
                        "Acknowledge"
                    };
                    acknowledge = ui.add_enabled(!a.acknowledged, c.primary(title)).clicked();
                });
            });
            let entry = self.alarms.history().iter().find(|r| {
                r.alarm.as_ref() == Some(s) && r.notice.source.ip().to_canonical() == a.source
            });
            let opened = ScrollArea::vertical()
                .id_salt("Alarm detail")
                .show(ui, |ui| {
                    active_detail(ui, c, catalog, a, entry.map(Box::as_ref))
                });
            if let Some(id) = opened.inner {
                self.record_id = Some(id);
                self.history = true;
            }
        });
        if acknowledge {
            self.alarms.acknowledge(number);
        }
    }

    fn events(&mut self, ui: &mut Ui, c: Palette, catalog: &Catalog) {
        let history = self.alarms.history();
        if history.is_empty() {
            ui.weak("No received notifications.");
            return;
        }
        let index = history
            .iter()
            .position(|r| Some(r.number) == self.record_id)
            .unwrap_or(0);
        let columns = [
            ("UTC", 0.17),
            ("TYPE", 0.11),
            ("CONDITION", 0.26),
            ("EVENT", 0.15),
            ("SEVERITY", 0.15),
            ("REPLY", 0.16),
        ];
        let selected = table(ui, c, columns, history.len(), Some(index), |i| {
            let r = &history[i];
            let reply = r.notice.reply;
            let (label, severity) = r.alarm.as_ref().map_or_else(
                || (object_name(catalog, &r.notice.oid), ("—".into(), c.quiet)),
                |s| {
                    (
                        condition(s),
                        (s.severity.label().into(), color(c, s.severity)),
                    )
                },
            );
            [
                (clock(&r.notice.time).into(), c.quiet),
                (
                    if reply == Reply::Trap {
                        "Trap"
                    } else {
                        "Inform"
                    }
                    .into(),
                    c.text,
                ),
                (label, c.text),
                (
                    r.outcome.label().into(),
                    match r.outcome {
                        Outcome::Cleared => c.accent,
                        Outcome::Invalid(_) | Outcome::Conflict | Outcome::Overload => c.error,
                        _ => c.text,
                    },
                ),
                severity,
                (
                    protocol(reply).into(),
                    match reply {
                        Reply::Trap => c.quiet,
                        Reply::Sent => c.accent,
                        _ => c.error,
                    },
                ),
            ]
        })
        .unwrap_or(index);
        let record = &history[selected];
        self.record_id = Some(record.number);
        ui.separator();
        ScrollArea::vertical()
            .id_salt(("Notification", record.number))
            .show(ui, |ui| {
                inspect(ui, c, catalog, record);
            });
    }
}

fn active_detail(
    ui: &mut Ui,
    c: Palette,
    catalog: &Catalog,
    a: &Occurrence,
    entry: Option<&Record>,
) -> Option<u64> {
    ui.weak("Local acknowledgment records review only. The condition stays active until cleared.");
    let mut opened = None;
    if let Some(r) = entry {
        notification_name(ui, c, catalog, &r.notice.oid);
        delivery(ui, c, r.notice.reply, Some(a.acknowledged));
        if ui.button("View history").clicked() {
            opened = Some(r.number);
        }
    } else {
        delivery(ui, c, a.reply, Some(a.acknowledged));
        ui.weak("The latest notification has left history.");
    }
    let s = &a.latest;
    let (code, sequence) = match s.revision {
        Revision::Sequence { code, sequence } => (code, sequence),
        Revision::Uptime { ticks, .. } => {
            ui.monospace(format!("{}    /    {}", a.source, s.resource));
            ui.label(format!(
                "First received   {}    ·    Last received   {}",
                a.first, s.timestamp
            ));
            uptime_detail(ui, s, ticks);
            return opened;
        }
    };
    ui.monospace(format!(
        "{}    /    {}    /    Code {code}",
        a.source, s.resource
    ));
    ui.label(format!(
        "First raised   {}    ·    Last raised   {}",
        a.first, s.timestamp
    ));
    ui.label(format!(
        "Occurrence   {}    ·    Sequence   {sequence}",
        s.id
    ));
    for (label, value) in [("Measurement", s.measurement), ("Threshold", s.threshold)] {
        if let Some(value) = value {
            let display = match code {
                1001 => format!(
                    "{:.1} V    /    Integer32   {value}",
                    f64::from(value) / 10.
                ),
                1002 => format!(
                    "{:.2} A    /    Integer32   {value}",
                    f64::from(value) / 100.
                ),
                _ => format!("Integer32   {value}"),
            };
            ui.colored_label(c.blue, format!("{label}    {display}"));
        }
    }
    opened
}

fn uptime_detail(ui: &mut Ui, s: &Snapshot, ticks: u32) {
    ui.label(format!(
        "Local occurrence   {}    ·    Agent uptime   {ticks} (1/100 s)",
        s.id
    ));
}

fn notification_name(ui: &mut Ui, c: Palette, catalog: &Catalog, oid: &Oid) {
    let name = catalog.name(oid);
    let numeric = oid.to_string();
    ui.horizontal_wrapped(|ui| {
        if name != numeric {
            ui.colored_label(c.blue, name);
        }
        ui.monospace(numeric);
    });
}

fn inspect(ui: &mut Ui, c: Palette, catalog: &Catalog, record: &Record) {
    let n = &record.notice;
    notification_name(ui, c, catalog, &n.oid);
    let profile = match n.level {
        Some(SecurityLevel::AuthPriv) => "SNMPv3 authPriv",
        Some(SecurityLevel::AuthNoPriv) => "SNMPv3 authNoPriv",
        Some(SecurityLevel::NoAuthNoPriv) => "SNMPv3 noAuthNoPriv",
        None => "SNMPv2c",
    };
    ui.weak(format!(
        "{}    /    {}    /    {}    /    {} bytes",
        n.source, profile, n.time, n.bytes
    ));
    if record.acknowledged == Some(false) && record.outcome == Outcome::Cleared {
        delivery(ui, c, n.reply, None);
        ui.weak("Cleared without local acknowledgment");
    } else {
        delivery(ui, c, n.reply, record.acknowledged);
    }
    match record.outcome {
        Outcome::Invalid(reason) => {
            ui.colored_label(c.error, reason);
        }
        Outcome::Test => {
            ui.weak("Test notification. No alarm raised.");
        }
        Outcome::Notification => {
            ui.weak("Notification recorded in History only.");
        }
        Outcome::Unknown => {
            ui.weak(MIB_HINT);
        }
        _ => {}
    }
    if record.gap {
        ui.colored_label(c.warn, "Earlier revisions are missing.");
    }
    if let Some(s) = &record.alarm {
        match s.revision {
            Revision::Sequence { code, sequence } => {
                ui.label(format!(
                    "{}    /    {}    /    {}    /    Sequence {sequence}",
                    s.timestamp, s.resource, s.id
                ));
                ui.label(format!(
                    "{}    /    Code {code}    /    {}",
                    record.outcome.label(),
                    s.message
                ));
            }
            Revision::Uptime { ticks, .. } => {
                ui.label(format!(
                    "{}    /    {}    /    {}",
                    record.outcome.label(),
                    s.resource,
                    s.message
                ));
                uptime_detail(ui, s, ticks);
            }
        }
    }
    if catalog.notification(&n.oid).is_some() {
        ui.collapsing("Notification definition", |ui| {
            notification_details(ui, catalog, &n.oid)
        });
    }
    ui.separator();
    let width = (ui.available_width() - 2. * ui.spacing().item_spacing.x).max(1.);
    let column = |ui: &mut Ui, fraction: f32, value: RichText| {
        ui.allocate_ui(egui::vec2(fraction * width, 22.), |ui| {
            ui.add(Label::new(value).truncate())
        })
        .inner
    };
    ui.horizontal(|ui| {
        column(
            ui,
            0.36,
            c.caption(format!("OBJECT ({})", n.bindings.len())),
        );
        column(ui, 0.30, c.caption("TYPE"));
        column(ui, 0.34, c.caption("VALUE"));
    });
    for field in &n.bindings {
        ui.horizontal(|ui| {
            let name = object_name(catalog, &field.oid);
            let value = preview(catalog.display(&field.oid, &field.value), 4096);
            let response = column(ui, 0.36, RichText::new(name).color(c.blue))
                | column(
                    ui,
                    0.30,
                    RichText::new(type_name(&field.value)).color(c.quiet),
                )
                | column(ui, 0.34, RichText::new(value));
            response.on_hover_ui(|ui| binding(ui, c, catalog, &field.oid, &field.value));
        });
    }
}
