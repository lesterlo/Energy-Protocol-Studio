//! The expanded rail overlays the workspace so panels do not resize on hover.
use super::*;
use egui::{Area, Button, Id, Key, Order, RichText, vec2};

#[derive(Default, Clone, Copy, PartialEq)]
pub(super) enum Protocol {
    #[default]
    Iec,
    Modbus,
    Bacnet,
    EthernetIp,
    Mqtt,
    Profinet,
    Snmp,
}

#[derive(PartialEq)]
enum Destination {
    Toggle,
    Workspace(Protocol),
    About,
}

#[derive(Default)]
pub(super) struct Rail {
    pub selected: Protocol,
    pinned: bool,
    focused: bool,
    dismissed: bool,
    entered: Option<f64>,
    left: Option<f64>,
    hovered: bool,
}

impl Rail {
    fn expanded(&self) -> bool {
        !self.dismissed && (self.pinned || self.hovered || self.focused)
    }

    fn dismiss(&mut self) {
        self.pinned = false;
        self.dismissed = true;
    }

    fn hover(&mut self, ui: &Ui, inside: bool) {
        let now = ui.input(|i| i.time);
        if inside {
            self.left = None;
            if now - *self.entered.get_or_insert(now) >= 0.11 {
                self.hovered = true;
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(110));
            }
        } else {
            self.entered = None;
            if now - *self.left.get_or_insert(now) >= 0.18 {
                self.hovered = false;
                if !self.focused {
                    self.dismissed = false;
                }
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(180));
            }
        }
    }
}

impl Workbench {
    pub(super) fn protocol_rail(&mut self, ui: &mut Ui) {
        let c = self.colors;
        let iec_live = self.snapshot.connected
            || self.goose.view.running
            || self.reports.active.is_some()
            || self.server.is_some();
        let count = self.snmp.unacknowledged();
        let rail = &mut self.rail;
        let slot = Panel::left("protocols")
            .exact_size(72.)
            .resizable(false)
            .frame(Frame::new().fill(c.panel))
            .show(ui, |_| {})
            .response
            .rect;
        let expanded = rail.expanded();
        let width = if expanded { 240. } else { 72. };
        let rect = egui::Rect::from_min_size(slot.min, vec2(width, slot.height()));
        let inside = !self.dialogs.about
            && ui.input(|i| i.pointer.hover_pos().is_some_and(|p| rect.contains(p)));
        rail.hover(ui, inside);
        if expanded
            && ui.input(|i| i.key_pressed(Key::Escape) || (!inside && i.pointer.any_pressed()))
        {
            rail.dismiss();
        }

        Area::new(Id::unique("protocol rail"))
            .fixed_pos(slot.min)
            .order(Order::Middle)
            .fade_in(false)
            .show(ui.ctx(), |ui| {
                ui.set_min_size(rect.size());
                ui.painter().rect_filled(rect, 0., c.panel);
                ui.painter()
                    .vline(rect.right(), rect.y_range(), (1., c.border));
                let mut focus = false;
                for (index, (glyph, name, live, destination)) in [
                    (icon::LIST, "Protocols", false, Destination::Toggle),
                    (
                        icon::TREE_STRUCTURE,
                        "IEC 61850",
                        iec_live,
                        Destination::Workspace(Protocol::Iec),
                    ),
                    (
                        icon::CIRCUITRY,
                        "Modbus",
                        self.modbus.active(),
                        Destination::Workspace(Protocol::Modbus),
                    ),
                    (
                        icon::BUILDINGS,
                        "BACnet",
                        self.bacnet.session.local.is_some(),
                        Destination::Workspace(Protocol::Bacnet),
                    ),
                    (
                        icon::NETWORK,
                        "EtherNet/IP",
                        self.ethernetip.session.connected(),
                        Destination::Workspace(Protocol::EthernetIp),
                    ),
                    (
                        icon::BROADCAST,
                        "MQTT",
                        self.mqtt.active(),
                        Destination::Workspace(Protocol::Mqtt),
                    ),
                    (
                        icon::GRAPH,
                        "PROFINET",
                        self.profinet.active(),
                        Destination::Workspace(Protocol::Profinet),
                    ),
                    (
                        icon::PULSE,
                        "SNMP",
                        self.snmp.active(),
                        Destination::Workspace(Protocol::Snmp),
                    ),
                    (icon::INFO, "About", false, Destination::About),
                ]
                .into_iter()
                .enumerate()
                {
                    let selected = destination == Destination::Workspace(rail.selected);
                    let top = if destination == Destination::About {
                        let top = rect.bottom() - 58.;
                        ui.painter()
                            .hline(rect.shrink(12.).x_range(), top - 10., (1., c.border));
                        top
                    } else {
                        rect.top() + 12. + index as f32 * 58.
                    };
                    let bounds = egui::Rect::from_min_size(
                        egui::pos2(rect.left() + 12., top),
                        vec2(width - 24., 46.),
                    );
                    let label = if expanded {
                        format!("{glyph}    {name}")
                    } else {
                        glyph.to_owned()
                    };
                    let button = Button::new(
                        RichText::new(label)
                            .size(if expanded { 17. } else { 23. })
                            .color(if selected { c.accent } else { c.text }),
                    )
                    .frame_when_inactive(selected)
                    .fill(if selected { c.tint } else { c.panel })
                    .stroke(egui::Stroke::NONE);
                    let response = ui.put(bounds, button);
                    let response =
                        if destination == Destination::Workspace(Protocol::Snmp) && count > 0 {
                            snmp::badge(ui, c, bounds.right_bottom() + vec2(0., -8.), count);
                            response.on_hover_text(format!("SNMP • {count} unacknowledged alarms"))
                        } else if expanded && !live {
                            response
                        } else {
                            response.on_hover_text(if live {
                                format!("{name} • Active")
                            } else {
                                name.into()
                            })
                        };
                    if live {
                        ui.painter().circle_filled(
                            bounds.right_top() + vec2(-7., 7.),
                            4.,
                            c.accent,
                        );
                    }
                    if selected {
                        ui.painter().vline(
                            bounds.left(),
                            bounds.shrink(9.).y_range(),
                            (3., c.accent),
                        );
                    }
                    focus |= response.has_focus();
                    if response.clicked() {
                        if destination == Destination::Toggle && !expanded {
                            rail.pinned = true;
                            rail.dismissed = false;
                        } else {
                            match destination {
                                Destination::Workspace(protocol) => rail.selected = protocol,
                                Destination::About => self.dialogs.about = true,
                                Destination::Toggle => {}
                            }
                            rail.dismiss();
                            response.surrender_focus();
                        }
                    }
                }
                rail.focused = focus;
            });
    }
}
