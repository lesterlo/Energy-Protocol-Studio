use super::{Entry, Palette, hex, history::History};
use egui::{ComboBox, DragValue, ScrollArea, Ui};
use engine::modbus::decode::{Format, Kind, Order};

#[derive(Default)]
pub(super) struct Viewer {
    tx: bool,
    payload: bool,
    offset: usize,
    format: Format,
    seek: bool,
    packed_bit: Option<u8>,
}

impl Viewer {
    pub fn inspect(&mut self, tx: bool, offset: usize) {
        self.packed_bit = None;
        self.tx = tx;
        self.payload = false;
        self.offset = offset;
        self.seek = true;
    }

    pub fn point(&mut self, offset: usize, format: Format, coil_bit: Option<u8>) {
        self.inspect(false, offset);
        // The viewer compares raw representations. Engineering scaling belongs to the point.
        self.format = Format {
            kind: format.kind,
            order: format.order,
            length: format.length,
            bit_offset: if format.kind == Kind::Bool {
                format.bit_offset
            } else {
                0
            },
            ..Default::default()
        };
        self.packed_bit = coil_bit;
    }

    pub fn show(&mut self, ui: &mut Ui, c: Palette, history: &mut History) {
        let Some(entry) = history.current().cloned() else {
            ui.heading("Hex Viewer");
            ui.weak(
                "Send a request, then select TX or RX in the traffic log to inspect its bytes.",
            );
            return;
        };
        ui.horizontal_wrapped(|ui| {
            let mut follow = history.follow();
            if ui.checkbox(&mut follow, "Follow latest").changed() {
                if follow {
                    self.packed_bit = None;
                }
                history.select((!follow).then(|| entry.clone()));
            }
            ui.separator();
            let tx = ui.selectable_value(&mut self.tx, true, "TX").changed();
            let rx = ui.selectable_value(&mut self.tx, false, "RX").changed();
            if tx || rx {
                self.packed_bit = None;
                self.offset = 0;
            }
            ui.separator();
            if ui
                .selectable_value(&mut self.payload, false, "Full frame")
                .changed()
            {
                self.offset = 0;
            }
            if ui
                .selectable_value(&mut self.payload, true, "Payload")
                .changed()
            {
                self.offset = entry.payload(self.tx).map_or(0, |range| range.start);
            }
        });
        ui.add(egui::Label::new(&entry.title).truncate())
            .on_hover_text(&entry.title);
        let raw = entry.raw(self.tx);
        let range = if self.payload {
            let Some(payload) = entry.payload(self.tx) else {
                ui.colored_label(c.warn, "No validated payload. Inspect the full frame.");
                return;
            };
            payload
        } else {
            0..raw.len()
        };
        if range.is_empty() {
            ui.weak("No bytes in this selection.");
            return;
        }
        self.offset = self.offset.clamp(range.start, range.end - 1);
        let height = (ui.available_height() - 205.).clamp(82., 280.);
        ScrollArea::vertical().id_salt("hex body").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(c.caption("FRAME OFFSET"));
                if ui
                    .add(DragValue::new(&mut self.offset).range(range.start..=range.end - 1))
                    .changed()
                {
                    self.seek = true;
                }
                ui.monospace(format!("0x{:04X}", self.offset));
                if let Some(addr) = entry.address(self.tx, self.offset) {
                    ui.weak(addr);
                }
                ui.separator();
                ComboBox::from_id_salt("kind")
                    .width(94.)
                    .selected_text(self.format.kind.to_string())
                    .show_ui(ui, |ui| {
                        for kind in Kind::ALL {
                            if ui
                                .selectable_value(&mut self.format.kind, kind, kind.to_string())
                                .changed()
                            {
                                self.packed_bit = None;
                                self.format.bit_offset = 0;
                                self.format.bit_width = 0;
                                self.format.length = self.format.length.max(1);
                            }
                        }
                    });
                match self.format.kind {
                    Kind::Ascii | Kind::Bcd | Kind::Hex | Kind::Binary | Kind::Utf8 => {
                        ui.label("Length");
                        let limit = if self.format.kind == Kind::Bcd {
                            8
                        } else {
                            260
                        };
                        ui.add(DragValue::new(&mut self.format.length).range(1..=limit));
                    }
                    Kind::Bool => {
                        ui.label("Bit");
                        if let Some(bit) = &mut self.packed_bit {
                            ui.add(DragValue::new(bit).range(0..=7));
                            ui.weak("Packed coil");
                        } else {
                            ui.add(DragValue::new(&mut self.format.bit_offset).range(0..=15));
                        }
                    }
                    _ => {}
                }
            });
            let count = if self.packed_bit.is_some() {
                1
            } else {
                self.format.bytes()
            };
            let padded = !count.is_multiple_of(2)
                && matches!(
                    self.format.kind,
                    Kind::Ascii | Kind::Utf8 | Kind::Hex | Kind::Binary | Kind::Bcd
                );
            self.grid(ui, c, &entry, range.clone(), count, height);
            let end = (self.offset + count).min(range.end);
            let selected = &raw[self.offset..end];
            ui.horizontal_wrapped(|ui| {
                ui.label(c.caption(format!("{} OF {count} BYTES", selected.len())));
                if ui.button("Copy bytes").clicked() {
                    ui.ctx().copy_text(hex(selected));
                }
                if padded {
                    ui.weak("Swapped orders include the padding byte.");
                } else {
                    ui.weak("Select an order to highlight the preferred value.");
                }
            });
            for order in Order::ALL {
                let mut format = self.format.clone();
                format.order = order;
                let decoded = if selected.len() != count {
                    Err(format!(
                        "Need {count} bytes, only {} available",
                        selected.len()
                    ))
                } else if let Some(bit) = self.packed_bit {
                    format.decode(&[(selected[0] >> bit) & 1])
                } else {
                    let wire_end = if padded && order != Order::Abcd {
                        (self.offset + count.next_multiple_of(2)).min(range.end)
                    } else {
                        end
                    };
                    format.decode(&raw[self.offset..wire_end])
                };
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(self.format.order == order, order.to_string())
                        .clicked()
                    {
                        self.format.order = order;
                    }
                    match decoded {
                        Ok(value) => {
                            let text = value.to_string();
                            if ui.button("Copy value").clicked() {
                                ui.ctx().copy_text(text.clone());
                            }
                            ui.add(
                                egui::Label::new(egui::RichText::new(&text).monospace().color(
                                    if self.format.order == order {
                                        c.accent
                                    } else {
                                        c.text
                                    },
                                ))
                                .truncate(),
                            )
                            .on_hover_text(&text);
                        }
                        Err(e) => {
                            ui.colored_label(c.warn, e);
                        }
                    }
                });
            }
        });
    }

    fn grid(
        &mut self,
        ui: &mut Ui,
        c: Palette,
        entry: &Entry,
        range: std::ops::Range<usize>,
        count: usize,
        height: f32,
    ) {
        let raw = entry.raw(self.tx);
        let columns = if ui.available_width() > 700. { 16 } else { 8 };

        ScrollArea::both()
            .id_salt("hex grid")
            .max_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(2., 2.);
                ui.spacing_mut().button_padding = egui::vec2(4., 2.);
                for start in range.clone().step_by(columns) {
                    let stop = (start + columns).min(range.end);
                    let row = ui.horizontal(|ui| {
                        ui.colored_label(
                            c.quiet,
                            egui::RichText::new(format!("{start:04X}  ")).monospace(),
                        );
                        for (i, b) in raw[start..stop].iter().enumerate() {
                            let index = start + i;
                            let selected = (self.offset..self.offset + count).contains(&index);
                            let text = egui::RichText::new(format!("{b:02X}"))
                                .monospace()
                                .color(if selected { c.accent } else { c.text });
                            if ui
                                .add(
                                    egui::Button::new(text)
                                        .selected(selected)
                                        .frame_when_inactive(selected),
                                )
                                .clicked()
                            {
                                self.offset = index;
                            }
                        }
                        if stop - start < columns {
                            ui.add_space((columns - (stop - start)) as f32 * 26.);
                        }
                        let ascii: String = raw[start..stop]
                            .iter()
                            .map(|&b| {
                                if (32..=126).contains(&b) {
                                    b as char
                                } else {
                                    '.'
                                }
                            })
                            .collect();
                        ui.colored_label(
                            c.quiet,
                            egui::RichText::new(format!("  {ascii}")).monospace(),
                        );
                    });
                    if self.seek && (start..stop).contains(&self.offset) {
                        row.response.scroll_to_me(Some(egui::Align::Center));
                        self.seek = false;
                    }
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspecting_a_point_uses_raw_values_and_preserves_order() {
        let mut viewer = Viewer::default();
        viewer.point(
            11,
            Format {
                kind: Kind::U32,
                order: Order::Cdab,
                scale: 0.1,
                addend: 3.,
                bit_offset: 4,
                bit_width: 8,
                ..Default::default()
            },
            None,
        );
        assert!(!viewer.tx && !viewer.payload);
        assert_eq!(viewer.offset, 11);
        assert_eq!(viewer.format.kind, Kind::U32);
        assert_eq!(viewer.format.order, Order::Cdab);
        assert_eq!(
            viewer.format.decode(&[0, 1, 0, 0]).unwrap().to_string(),
            "1"
        );
    }

    #[test]
    fn manual_inspection_leaves_packed_coil_mode() {
        let mut viewer = Viewer::default();
        viewer.point(
            9,
            Format {
                kind: Kind::Bool,
                ..Default::default()
            },
            Some(6),
        );
        assert_eq!(viewer.packed_bit, Some(6));
        viewer.inspect(true, 0);
        assert_eq!(viewer.packed_bit, None);
        assert_eq!(viewer.offset, 0);
        assert!(viewer.tx);
    }
}
