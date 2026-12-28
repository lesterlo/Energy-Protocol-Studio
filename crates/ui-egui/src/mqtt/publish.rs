use super::*;
use connection::{endpoint, listeners};

#[derive(Clone, Copy, Default, PartialEq)]
enum Format {
    #[default]
    Text,
    Json,
    Hex,
}

#[derive(Default)]
pub(super) struct Composer {
    pub topic: String,
    body: String,
    format: Format,
    qos: u8,
    retain: bool,
}

fn decode_hex(text: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut high = None;
    for ch in text.chars().filter(|ch| !ch.is_ascii_whitespace()) {
        let digit = ch
            .to_digit(16)
            .ok_or("Use hexadecimal byte pairs, e.g. 00 FF")? as u8;
        if let Some(n) = high.take() {
            bytes.push(n * 16 + digit);
        } else {
            high = Some(digit);
        }
    }
    if high.is_some() {
        return Err("Incomplete hex byte".into());
    }
    Ok(bytes)
}

impl Composer {
    pub fn fields(&mut self, ui: &mut Ui) {
        ui.label("Topic");
        edit(
            ui,
            &mut self.topic,
            ui.available_width(),
            "energy/meter01/command",
        );
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.format, Format::Text, "UTF-8");
            ui.selectable_value(&mut self.format, Format::Json, "JSON");
            ui.selectable_value(&mut self.format, Format::Hex, "Hex");
            ui.separator();
            qos(ui, &mut self.qos);
            ui.checkbox(&mut self.retain, "Retain");
        });
        ui.label("Payload");
        ScrollArea::vertical()
            .id_salt("payload")
            .max_height(154.)
            .show(ui, |ui| {
                ui.add(
                    TextEdit::multiline(&mut self.body)
                        .code_editor()
                        .char_limit(MAX_PAYLOAD * 3)
                        .desired_width(ui.available_width())
                        .desired_rows(4),
                );
            });
        if self.retain
            && self.body.trim().is_empty()
            && (self.body.is_empty() || self.format == Format::Hex)
        {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "An empty retained payload deletes the retained message.",
            );
        }
    }

    pub fn message(&self) -> Result<Publication, String> {
        let payload = match self.format {
            Format::Text => self.body.as_bytes().to_vec(),
            Format::Hex => decode_hex(&self.body)?,
            Format::Json => {
                serde_json::from_str::<serde_json::Value>(&self.body)
                    .map_err(|e| format!("Invalid JSON · {e}"))?;
                self.body.as_bytes().to_vec()
            }
        };
        let msg = Publication {
            topic: self.topic.clone(),
            payload,
            qos: self.qos,
            retain: self.retain,
        };
        msg.validate()?;
        Ok(msg)
    }
}

pub(super) enum Review {
    Will(ClientConfig),
    Lan(BrokerConfig),
    Publish {
        destination: String,
        generation: u64,
        message: Publication,
    },
}

fn destination(cfg: &ClientConfig) -> String {
    let protocol = match cfg.version {
        Version::V311 => "3.1.1",
        Version::V5 => "5.0",
    };
    format!(
        "{}   /   MQTT {protocol}   /   ID {:?}",
        endpoint(cfg),
        cfg.client_id
    )
}

pub(super) fn hex(ui: &mut Ui, payload: &[u8], height: f32) {
    let row = ui.text_style_height(&egui::TextStyle::Monospace);
    ScrollArea::vertical()
        .id_salt("full payload")
        .max_height(height)
        .show_rows(ui, row, payload.len().div_ceil(16), |ui, rows| {
            for n in rows {
                let offset = n * 16;
                let end = (offset + 16).min(payload.len());
                let data = payload[offset..end]
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                ui.monospace(format!("{offset:06X}    {data}"));
            }
        });
}

fn review_message(ui: &mut Ui, c: Palette, target: &str, msg: &Publication) {
    ui.label(target);
    ui.label(format!("Topic   {:?}", msg.topic));
    ui.label(format!(
        "QoS {}    /    Retain {}    /    {} bytes",
        msg.qos,
        msg.retain,
        msg.payload.len()
    ));
    if msg.retain && msg.payload.is_empty() {
        ui.colored_label(c.warn, "This deletes the retained message.");
    }
    if !msg.payload.is_empty() {
        if let Ok(body) = std::str::from_utf8(&msg.payload) {
            let end = body.floor_char_boundary(512);
            ui.label(format!(
                "UTF-8 preview   {:?}{}",
                &body[..end],
                if end < body.len() { "…" } else { "" }
            ));
        }
        ui.label(c.caption("EXACT BYTES   /   HEX"));
        hex(ui, &msg.payload, 134.);
    }
}

impl Review {
    fn show(&self, ui: &mut Ui, c: Palette) {
        match self {
            Review::Will(cfg) => {
                ui.heading("Connect with a Last Will?");
                ui.colored_label(c.warn,"After a lost connection the broker may publish these bytes, including after automatic reconnects.");
                if let Some(msg) = &cfg.will {
                    review_message(ui, c, &destination(cfg), msg);
                }
            }
            Review::Lan(cfg) => {
                ui.heading("Allow network access?");
                ui.colored_label(c.warn, "These listeners may be reachable by other devices.");
                for addr in listeners(cfg) {
                    ui.monospace(addr);
                }
                if cfg.username.is_empty() {
                    ui.colored_label(
                        c.warn,
                        "Anonymous access • Use only on an isolated lab network.",
                    );
                } else {
                    ui.label(format!("Username   {:?}", cfg.username));
                    if cfg.tcp.is_some() || cfg.ws.is_some() {
                        ui.colored_label(
                            c.warn,
                            "MQTT and WS send credentials and payloads in plaintext.",
                        );
                    }
                }
                if cfg.ws.is_some() || cfg.wss.is_some() {
                    if cfg.origins.is_empty() {
                        ui.colored_label(c.warn, "Any browser origin can connect.");
                    } else {
                        ui.label(format!("Allowed origins   {:?}", cfg.origins));
                    }
                }
                if cfg.require_client_cert && (cfg.tcp.is_some() || cfg.ws.is_some()) {
                    ui.colored_label(c.warn, "Only MQTTS and WSS require a client certificate.");
                }
            }
            Review::Publish {
                destination,
                message,
                ..
            } => {
                ui.heading("Confirm publication");
                ui.colored_label(c.warn, "This message may control equipment.");
                review_message(ui, c, destination, message);
            }
        }
    }
}

fn current_session(state: &Snapshot, generation: u64) -> bool {
    state.state == State::Running && state.generation == generation
}

impl View {
    pub(super) fn publish(&mut self, ui: &mut Ui, c: Palette) {
        ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Publish");
            let connected = self.client_state.state == State::Running;
            if connected {
                ui.colored_label(c.accent, destination(&self.settings.client));
            } else {
                ui.weak("Connect a client to publish.");
            }
            self.composer.fields(ui);
            ui.weak(
                "1 MiB maximum. To clear a retained message, select Retain and leave UTF-8 empty.",
            );
            if ui
                .add_enabled(connected, c.primary("Review publish"))
                .clicked()
            {
                match self.composer.message() {
                    Ok(message) => {
                        self.error = None;
                        self.review = Some(Review::Publish {
                            destination: destination(&self.settings.client),
                            generation: self.client_state.generation,
                            message,
                        });
                    }
                    Err(e) => self.error = Some(e),
                }
            }
        });
    }

    fn approve(&mut self, review: Review) -> Result<(), String> {
        match review {
            Review::Publish {
                destination: target,
                generation,
                message,
            } if current_session(&self.client.snapshot(), generation)
                && destination(&self.settings.client) == target
                && self.composer.message()? == message =>
            {
                self.client.publish(generation, message)?;
                self.tab = Tab::Traffic;
                Ok(())
            }
            Review::Will(cfg) if self.settings.client_config()? == cfg => self.client.start(cfg),
            Review::Lan(cfg) if self.settings.broker_config()? == cfg => self.broker.start(cfg),
            _ => Err("Settings or session changed. Review again before sending.".into()),
        }
    }

    pub(super) fn confirm(&mut self, ctx: &egui::Context, c: Palette) {
        let Some(review) = self.review.take() else {
            return;
        };
        let mut approved = false;
        let modal = egui::Modal::new(egui::Id::unique("MQTT confirmation")).show(ctx, |ui| {
            ui.set_width(528.);
            ScrollArea::vertical()
                .max_height(394.)
                .show(ui, |ui| review.show(ui, c));
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    ui.close();
                }
                let label = match &review {
                    Review::Will(_) => "Connect with Will",
                    Review::Lan(_) => "Allow & start",
                    Review::Publish { message, .. }
                        if message.retain && message.payload.is_empty() =>
                    {
                        "Confirm delete"
                    }
                    Review::Publish { .. } => "Confirm send",
                };
                approved = ui.add(c.primary(label)).clicked();
            });
        });
        if approved {
            self.error = self.approve(review).err();
        } else if !modal.should_close() {
            self.review = Some(review);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Key, Modifiers, Pos2, RawInput, Rect, Shape, vec2};
    use std::{
        net::TcpListener,
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn composer_checks_wire_bytes_and_retained_deletion() {
        let mut composer = Composer {
            topic: "lab/value".into(),
            format: Format::Hex,
            retain: true,
            ..Default::default()
        };
        for text in ["0", "Z0", "0xff"] {
            composer.body = text.into();
            assert!(composer.message().is_err());
        }
        composer.body = "00 08\nfF".into();
        assert_eq!(composer.message().unwrap().payload, [0, 8, 255]);
        composer.body = " ".into();
        let delete = composer.message().unwrap();
        assert!(delete.payload.is_empty() && delete.retain);
        composer.format = Format::Json;
        assert!(composer.message().is_err());
        composer.body = " { \"x\" : 1 } ".into();
        assert_eq!(
            composer.message().unwrap().payload,
            composer.body.as_bytes()
        );
        composer.format = Format::Text;
        composer.body = "x".repeat(MAX_PAYLOAD + 1);
        assert!(composer.message().is_err());
    }

    fn until(mut check: impl FnMut() -> bool) {
        let start = Instant::now();
        while !check() {
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(15));
        }
    }

    fn review(view: &View) -> Review {
        Review::Publish {
            destination: destination(&view.settings.client),
            generation: view.client.snapshot().generation,
            message: view.composer.message().unwrap(),
        }
    }

    #[test]
    fn only_a_matching_live_review_can_send() {
        let mut view = View::default();
        let port = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        view.settings.broker.tcp = Some(port);
        view.settings.client.port = port;
        view.broker
            .start(view.settings.broker_config().unwrap())
            .unwrap();
        until(|| view.broker.snapshot().state == State::Running);
        view.client
            .start(view.settings.client_config().unwrap())
            .unwrap();
        until(|| view.client.snapshot().state == State::Running);
        view.composer.topic = "lab/value".into();
        view.composer.retain = true;
        view.composer.body = "42".into();
        let stale = review(&view);
        view.client.stop();
        until(|| view.client.snapshot().state == State::Idle);
        view.client
            .start(view.settings.client_config().unwrap())
            .unwrap();
        until(|| view.client.snapshot().state == State::Running);
        assert!(view.approve(stale).is_err());
        let changed = review(&view);
        view.settings.client.host = "localhost".into();
        assert!(view.approve(changed).is_err());
        view.settings.client.host = "127.0.0.1".into();
        let changed = review(&view);
        view.composer.body = "43".into();
        assert!(view.approve(changed).is_err());
        view.refresh();
        view.review = Some(review(&view));
        let ctx = Context::default();
        for cancel in [false, false, true] {
            let mut input = RawInput::default();
            if cancel {
                input.events.push(Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
            }
            ctx.run_ui(input, |ui| view.panels(ui, Palette::new(false)))
                .textures_delta
                .clear();
            assert_eq!(view.review.is_none(), cancel);
        }
        assert!(view.broker.snapshot().retained.is_empty());
        view.approve(review(&view)).unwrap();
        until(|| !view.broker.snapshot().retained.is_empty());
        view.composer.body.clear();
        view.approve(review(&view)).unwrap();
        until(|| view.broker.snapshot().retained.is_empty());
    }

    #[test]
    fn workspace_actions_fit_both_themes_and_window_sizes() {
        for dark in [true, false] {
            let colors = Palette::new(dark);
            let ctx = Context::default();
            colors.apply(&ctx, dark);
            for size in [vec2(960., 620.), vec2(1360., 850.)] {
                let screen = Rect::from_min_size(Pos2::ZERO, size);
                let mut view = View::default();
                for (tab, role, action) in [
                    (Tab::Topics, Role::Client, "Subscribe"),
                    (Tab::Watch, Role::Client, "Watch   /   0"),
                    (Tab::Traffic, Role::Client, "Follow latest"),
                    (Tab::Publish, Role::Client, "Review publish"),
                    (Tab::Broker, Role::Broker, "Start broker"),
                ] {
                    view.tab = tab;
                    view.settings.role = role;
                    let mut frame = || {
                        ctx.run_ui(
                            RawInput {
                                screen_rect: Some(screen),
                                ..Default::default()
                            },
                            |ui| view.panels(ui, colors),
                        )
                    };
                    frame().textures_delta.clear();
                    let mut output = frame();
                    output.textures_delta.clear();
                    assert!(output.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == action && screen.contains_rect(t.visual_bounding_rect()))), "{action} at {size:?}");
                }
            }
        }
    }
}
