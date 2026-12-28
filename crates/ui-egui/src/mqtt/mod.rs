//! Both sessions and all message data live only for the lifetime of this window.
mod connection;
mod monitor;
mod publish;

use super::Palette;
use connection::Settings;
use egui::{Button, CentralPanel, ComboBox, Label, Panel, RichText, ScrollArea, TextEdit, Ui};
use engine::mqtt::{
    Broker, BrokerConfig, Client, ClientConfig, Direction, Event, MAX_PAYLOAD, Publication,
    Snapshot, State, Tls, Transport, Version,
};
use monitor::Monitor;
use publish::{Composer, Review};

#[derive(Default, PartialEq, Clone, Copy)]
enum Tab {
    #[default]
    Topics,
    Watch,
    Traffic,
    Publish,
    Broker,
}

#[derive(Default, PartialEq, Eq, Clone, Copy, Debug)]
enum Role {
    #[default]
    Client,
    Broker,
}

#[derive(Default)]
pub(super) struct View {
    client: Client,
    broker: Broker,
    client_state: Snapshot,
    broker_state: Snapshot,
    settings: Settings,
    monitor: Monitor,
    composer: Composer,
    review: Option<Review>,
    tab: Tab,
    error: Option<String>,
}

fn active(state: State) -> bool {
    matches!(state, State::Starting | State::Running | State::Stopping)
}

fn edit(ui: &mut Ui, text: &mut String, width: f32, hint: &str) {
    ui.add(
        TextEdit::singleline(text)
            .desired_width(width)
            .hint_text(hint)
            .char_limit(4096),
    );
}

fn qos(ui: &mut Ui, value: &mut u8) {
    ComboBox::from_id_salt("QoS")
        .width(78.)
        .selected_text(format!("QoS {value}"))
        .show_ui(ui, |ui| {
            for n in 0..=2 {
                ui.selectable_value(value, n, format!("QoS {n}"));
            }
        });
}

impl View {
    pub fn active(&self) -> bool {
        active(self.client_state.state) || active(self.broker_state.state)
    }

    pub fn refresh(&mut self) {
        self.client_state = self.client.snapshot();
        self.broker_state = self.broker.snapshot();
        self.monitor
            .ingest(self.client.drain(), self.broker.drain());
    }

    fn status(&mut self, ui: &mut Ui, c: Palette) {
        ui.horizontal_wrapped(|ui| {
            ui.heading("MQTT");
            for (name, s) in [
                ("Client", &self.client_state),
                ("Broker", &self.broker_state),
            ] {
                ui.separator();
                let (label, color) = match s.state {
                    State::Idle => ("Stopped", c.quiet),
                    State::Starting => ("Starting", c.warn),
                    State::Running if name == "Client" => ("Connected", c.accent),
                    State::Running => ("Running", c.accent),
                    State::Stopping => ("Stopping", c.warn),
                    State::Failed => ("Failed", c.error),
                };
                ui.colored_label(color, format!("{name}   /   {label}"))
                    .on_hover_text(&s.detail);
            }
            ui.separator();
            let lost = self.client_state.dropped + self.broker_state.dropped;
            ui.colored_label(
                if lost > 0 { c.warn } else { c.quiet },
                format!("{lost} dropped   ·   {} evicted", self.monitor.evicted),
            )
            .on_hover_text("Worker queue drops and oldest traffic rows removed by history limits");
        });
        for s in [&self.client_state, &self.broker_state] {
            if s.state == State::Failed {
                ui.add(Label::new(RichText::new(&s.detail).color(c.error)).truncate())
                    .on_hover_text(&s.detail);
            }
        }
        if let Some(e) = &self.error {
            let close = ui
                .horizontal(|ui| {
                    let close = ui.small_button("Dismiss").clicked();
                    ui.add(Label::new(RichText::new(e).color(c.error)).truncate())
                        .on_hover_text(e);
                    close
                })
                .inner;
            if close {
                self.error = None;
            }
        }
    }

    pub fn panels(&mut self, ui: &mut Ui, c: Palette) {
        Panel::top("MQTT status")
            .frame(c.panel(14, 8))
            .show(ui, |ui| self.status(ui, c));
        let width = if ui.available_width() < 1050. {
            293.
        } else {
            344.
        };
        Panel::left("MQTT settings")
            .exact_size(width)
            .resizable(false)
            .frame(c.panel(14, 12))
            .show(ui, |ui| self.connection(ui, c));
        CentralPanel::default()
            .frame(egui::Frame::new().fill(c.canvas).inner_margin(14))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (tab, title) in [
                        (Tab::Topics, "Topics"),
                        (Tab::Watch, "Watch"),
                        (Tab::Traffic, "Traffic"),
                        (Tab::Publish, "Publish"),
                        (Tab::Broker, "Broker"),
                    ] {
                        if c.tab(ui, self.tab == tab, title) {
                            self.tab = tab;
                        }
                    }
                });
                ui.separator();
                ui.add_space(5.);
                ui.push_id(("MQTT", self.tab as u8), |ui| match self.tab {
                    Tab::Topics => self.topics(ui, c),
                    Tab::Watch => self.watch(ui, c),
                    Tab::Traffic => self.monitor.traffic(ui, c),
                    Tab::Publish => self.publish(ui, c),
                    Tab::Broker => self.broker_status(ui, c),
                });
            });
        self.confirm(ui.ctx(), c);
    }
}
