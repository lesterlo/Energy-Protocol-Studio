use egui::{
    Button, Color32, Context, FontDefinitions, FontId, Frame, Margin, RichText, Stroke, TextStyle,
    Theme, Ui, vec2,
};

#[derive(Clone, Copy)]
pub struct Palette {
    pub canvas: Color32,
    pub panel: Color32,
    pub raised: Color32,
    pub border: Color32,
    pub text: Color32,
    pub quiet: Color32,
    pub accent: Color32,
    pub tint: Color32,
    pub blue: Color32,
    pub error: Color32,
    pub warn: Color32,
}

impl Palette {
    pub fn new(dark: bool) -> Self {
        use egui::hex_color as hex;
        if dark {
            Self {
                canvas: hex!("#10151c"),
                panel: hex!("#171e28"),
                raised: hex!("#202b39"),
                border: hex!("#2f3b4b"),
                text: hex!("#e4ebf3"),
                quiet: hex!("#9aadc2"),
                accent: hex!("#52d6c1"),
                tint: hex!("#143b40"),
                blue: hex!("#80b9ff"),
                error: hex!("#ff887e"),
                warn: hex!("#f8bb64"),
            }
        } else {
            Self {
                canvas: hex!("#ffffff"),
                panel: hex!("#f3f6fa"),
                raised: hex!("#e8eef5"),
                border: hex!("#cfd9e3"),
                text: hex!("#172735"),
                quiet: hex!("#526678"),
                accent: hex!("#007567"),
                tint: hex!("#d6f3ee"),
                blue: hex!("#18599d"),
                error: hex!("#b52426"),
                warn: hex!("#925510"),
            }
        }
    }

    pub fn apply(self, ctx: &Context, dark: bool) {
        ctx.set_theme(if dark { Theme::Dark } else { Theme::Light });
        ctx.global_style_mut(|style| {
            style.text_styles.extend([
                (TextStyle::Small, FontId::proportional(12.)),
                (TextStyle::Body, FontId::proportional(14.)),
                (TextStyle::Button, FontId::proportional(14.)),
                (TextStyle::Monospace, FontId::monospace(13.)),
                (TextStyle::Heading, FontId::proportional(19.)),
            ]);
            style.spacing.interact_size.y = 26.;
            style.spacing.item_spacing = vec2(7., 6.);
            style.spacing.button_padding = vec2(9., 5.);
            style.spacing.window_margin = Margin::same(18);
            style.spacing.indent = 15.;
            let v = &mut style.visuals;
            v.panel_fill = self.panel;
            v.window_fill = self.panel;
            v.window_stroke = Stroke::new(1., self.border);
            v.text_edit_bg_color = Some(self.canvas);
            v.extreme_bg_color = self.canvas;
            v.faint_bg_color = self.panel;
            v.weak_text_color = Some(self.quiet);
            v.selection.bg_fill = self.tint;
            v.selection.stroke = Stroke::new(1., self.accent);
            v.hyperlink_color = self.blue;
            v.error_fg_color = self.error;
            v.warn_fg_color = self.warn;
            let w = &mut v.widgets;
            for widget in [
                &mut w.noninteractive,
                &mut w.inactive,
                &mut w.hovered,
                &mut w.active,
                &mut w.open,
            ] {
                widget.corner_radius = 5.into();
                widget.fg_stroke.color = self.text;
                widget.bg_stroke = Stroke::new(1., self.border);
                widget.expansion = 0.;
                widget.weak_bg_fill = self.raised;
                widget.bg_fill = self.raised;
            }
            w.noninteractive.bg_fill = self.panel;
            w.hovered.bg_stroke.color = self.quiet;
            w.active.bg_stroke.color = self.accent;
            w.active.weak_bg_fill = self.tint;
        });
    }

    pub fn primary(self, label: impl Into<String>) -> Button<'static> {
        Button::new(RichText::new(label).strong().color(Color32::WHITE))
            .fill(egui::hex_color!("#007b70"))
            .stroke(Stroke::new(1., self.accent))
            .min_size(vec2(0., 29.))
    }

    pub fn panel(self, x: i8, y: i8) -> Frame {
        Frame::new()
            .fill(self.panel)
            .inner_margin(Margin::symmetric(x, y))
    }

    pub fn caption(self, text: impl Into<String>) -> RichText {
        RichText::new(text).size(12.).strong().color(self.quiet)
    }

    pub fn tab(self, ui: &mut Ui, active: bool, title: &str) -> bool {
        let text = RichText::new(title).color(if active { self.accent } else { self.quiet });
        let response = ui.add(
            Button::new(text)
                .frame_when_inactive(false)
                .min_size(vec2(0., 31.)),
        );
        if active {
            ui.painter().hline(
                response.rect.x_range(),
                response.rect.bottom(),
                Stroke::new(2., self.accent),
            );
        }
        response.clicked()
    }
}

pub fn install_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    ctx.set_fonts(fonts);
}

pub fn icon_button(ui: &mut Ui, icon: &str, tip: &str) -> bool {
    ui.add(Button::new(RichText::new(icon).size(17.)).frame_when_inactive(false))
        .on_hover_text(tip)
        .clicked()
}
