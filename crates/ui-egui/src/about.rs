use super::{BUILD_VERSION, Dialogs, Palette};
use egui::{Align, ColorImage, Context, Grid, Id, Label, Layout, Modal, RichText, Ui, vec2};

impl Dialogs {
    pub(super) fn show_about(&mut self, ctx: &Context, colors: Palette) {
        let icon = self.about_icon.get_or_insert_with(|| {
            let image =
                eframe::icon_data::from_png_bytes(include_bytes!("../../../packaging/icon.png"))
                    .expect("bundled application icon");
            let size = [image.width as usize, image.height as usize];
            ctx.load_texture(
                "Application icon",
                ColorImage::from_rgba_unmultiplied(size, &image.rgba),
                Default::default(),
            )
        });
        let modal = Modal::new(Id::unique("about"))
            .frame(egui::Frame::window(&ctx.global_style()))
            .show(ctx, |ui| {
                ui.set_width(524.);
                ui.horizontal(|ui| {
                    ui.image((icon.id(), vec2(64., 64.)));
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Energy Protocol Studio").size(21.).strong());
                        ui.horizontal(|ui| {
                            ui.weak("Version");
                            ui.add(
                                Label::new(
                                    RichText::new(BUILD_VERSION)
                                        .monospace()
                                        .size(14.)
                                        .color(colors.accent),
                                )
                                .selectable(true),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button("Copy version").clicked() {
                                    ui.ctx().copy_text(BUILD_VERSION.to_owned());
                                }
                            });
                        });
                    });
                });
                ui.separator();
                details(ui, colors);
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(concat!(
                            env!("CARGO_PKG_LICENSE"),
                            "  ·  Built with libiec61850, bacnet-stack and egui"
                        ))
                        .size(13.)
                        .color(colors.quiet),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(colors.primary("Close")).clicked() {
                            ui.close();
                        }
                    });
                });
            });
        if modal.should_close() {
            self.about = false;
        }
    }
}

fn details(ui: &mut Ui, colors: Palette) {
    ui.label(colors.caption("SUPPORTED PROTOCOLS"));
    Grid::new("protocols")
        .min_col_width(97.)
        .spacing(vec2(8., 5.))
        .show(ui, |ui| {
            for (name, support) in [
                ("IEC 61850", "MMS, GOOSE, SCL and reports"),
                ("Modbus", "TCP and serial RTU"),
                ("BACnet", "BACnet/IP and MS/TP  ·  Read only"),
                ("MQTT", "3.1.1 and 5.0  ·  Client and test broker"),
                ("EtherNet/IP", "Explicit CIP messaging  ·  Read only"),
                ("PROFINET", "Offline meter lab and PCAP replay"),
                ("SNMP", "v2c and v3  ·  Read only"),
            ] {
                ui.label(name);
                ui.weak(support);
                ui.end_row();
            }
        });
    ui.add_space(3.);
    ui.colored_label(
        colors.warn,
        "Confirmed report monitoring writes reservation and enable settings.",
    );
    ui.colored_label(
        colors.warn,
        "Modbus writes, raw requests and MQTT publishes can control devices.",
    );
    ui.separator();
    ui.label(colors.caption("KEYBOARD SHORTCUTS    /    CTRL OR COMMAND"));
    Grid::new("shortcuts")
        .min_col_width(97.)
        .spacing(vec2(8., 5.))
        .show(ui, |ui| {
            for (workspace, shortcuts) in [
                (
                    "IEC 61850",
                    "K  Commands      E  Export CSV      J  Activity",
                ),
                (
                    "MMS",
                    "N  New profile      F  Find in tree      B  Device tree",
                ),
                ("Modbus", "O  Open JSON in Device Template"),
            ] {
                ui.weak(workspace);
                ui.label(shortcuts);
                ui.end_row();
            }
        });
}

#[cfg(test)]
mod tests;
