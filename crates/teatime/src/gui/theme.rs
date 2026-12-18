use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Key, Layout, Margin, Order, Rect,
    Response, RichText, Sense, Stroke, StrokeKind, TextStyle, Ui, Vec2,
    epaint::FontColorTransferFunction, pos2, vec2,
};

use crate::config::Theme;

use super::terminal::rgb;

pub const RADIUS_SM: u8 = 4;
pub const RADIUS_MD: u8 = 6;
pub const RADIUS_LG: u8 = 10;
pub const CHROME_HEIGHT: f32 = 32.0;
pub const VERTICAL_CHROME_WIDTH: f32 = 160.0;
pub const SIDEBAR_WIDTH: f32 = 216.0;
pub(super) const UI_TEXT_SIZE: f32 = 14.0;

pub(super) fn terminal_text_transfer(theme: &Theme) -> FontColorTransferFunction {
    if relative_luminance(rgb(theme.foreground)) > relative_luminance(rgb(theme.background)) {
        FontColorTransferFunction::DARK_MODE_DEFAULT
    } else {
        FontColorTransferFunction::LIGHT_MODE_DEFAULT
    }
}

fn relative_luminance(color: Color32) -> f32 {
    let linear = egui::Rgba::from(color);
    0.2126 * linear.r() + 0.7152 * linear.g() + 0.0722 * linear.b()
}

#[derive(Clone, Copy, Debug)]
pub struct Chrome {
    pub dark: bool,
    pub base: Color32,
    pub surface: Color32,
    pub surface_raised: Color32,
    pub surface_hover: Color32,
    pub edge: Color32,
    pub edge_strong: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub text_faint: Color32,
    pub accent: Color32,
    pub accent_subtle: Color32,
    pub status_ok: Color32,
    pub status_warn: Color32,
    pub status_danger: Color32,
    pub danger_subtle: Color32,
    pub scrim: Color32,
}

impl Chrome {
    pub fn new(dark: bool) -> Self {
        let rgb = Color32::from_rgb;
        if dark {
            Self {
                dark: true,
                base: rgb(17, 18, 20),
                surface: rgb(24, 25, 28),
                surface_raised: rgb(32, 34, 38),
                surface_hover: rgb(40, 43, 49),
                edge: rgb(44, 47, 54),
                edge_strong: rgb(64, 69, 79),
                text: rgb(232, 234, 238),
                text_muted: rgb(146, 152, 164),
                text_faint: rgb(100, 106, 118),
                accent: rgb(91, 155, 248),
                accent_subtle: rgb(34, 50, 74),
                status_ok: rgb(63, 185, 122),
                status_warn: rgb(224, 165, 75),
                status_danger: rgb(229, 92, 99),
                danger_subtle: rgb(61, 31, 34),
                scrim: Color32::from_black_alpha(152),
            }
        } else {
            Self {
                dark: false,
                base: rgb(244, 245, 247),
                surface: rgb(236, 238, 241),
                surface_raised: rgb(255, 255, 255),
                surface_hover: rgb(225, 228, 234),
                edge: rgb(214, 218, 225),
                edge_strong: rgb(180, 187, 198),
                text: rgb(24, 26, 31),
                text_muted: rgb(92, 99, 112),
                text_faint: rgb(138, 145, 158),
                accent: rgb(37, 99, 235),
                accent_subtle: rgb(219, 234, 254),
                status_ok: rgb(30, 158, 90),
                status_warn: rgb(183, 121, 31),
                status_danger: rgb(220, 38, 38),
                danger_subtle: rgb(254, 226, 226),
                scrim: Color32::from_black_alpha(96),
            }
        }
    }

    pub fn apply(self, ctx: &egui::Context, text_transfer: FontColorTransferFunction) {
        let theme = if self.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        };
        ctx.set_theme(theme);
        ctx.style_mut_of(theme, |style| {
            style.visuals = self.visuals();
            // egui shares one font atlas between terminal text and the interface.
            style.visuals.text_options.color_transfer_function = text_transfer;
            for text_style in [TextStyle::Body, TextStyle::Button] {
                style
                    .text_styles
                    .insert(text_style, FontId::proportional(UI_TEXT_SIZE));
            }
            style.spacing.item_spacing = vec2(6.0, 6.0);
            style.spacing.button_padding = vec2(8.0, 4.0);
            style.spacing.window_margin = Margin::same(16);
            style.spacing.menu_margin = Margin::same(6);
            style.spacing.menu_spacing = 4.0;
            style.spacing.interact_size.y = 26.0;
            style.spacing.combo_height = 240.0;
            style.spacing.scroll.bar_width = 6.0;
            style.spacing.scroll.bar_inner_margin = 2.0;
            style.spacing.scroll.bar_outer_margin = 2.0;
            style.interaction.tooltip_delay = 0.35;
        });
    }

    pub fn visuals(self) -> egui::Visuals {
        let mut visuals = if self.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        let radius = CornerRadius::same(RADIUS_MD);

        visuals.panel_fill = self.base;
        visuals.window_fill = self.surface_raised;
        visuals.faint_bg_color = self.surface;
        visuals.extreme_bg_color = self.base;
        visuals.override_text_color = Some(self.text);
        visuals.warn_fg_color = self.status_warn;
        visuals.error_fg_color = self.status_danger;
        visuals.hyperlink_color = self.accent;
        visuals.window_corner_radius = CornerRadius::ZERO;
        visuals.window_stroke = Stroke::new(1.0, self.edge);
        visuals.menu_corner_radius = CornerRadius::ZERO;

        visuals.selection.bg_fill = self.accent_subtle;
        visuals.selection.stroke = Stroke::new(1.0, self.accent);

        visuals.widgets.noninteractive.bg_fill = self.surface;
        visuals.widgets.noninteractive.weak_bg_fill = Color32::TRANSPARENT;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.edge);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, self.text_muted);
        visuals.widgets.noninteractive.corner_radius = radius;

        // Quiet low-chrome controls: no loud 1px border around every resting button.
        visuals.widgets.inactive.bg_fill = self.surface_raised;
        visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        visuals.widgets.inactive.bg_stroke = Stroke::NONE;
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, self.text);
        visuals.widgets.inactive.corner_radius = radius;

        visuals.widgets.hovered.bg_fill = self.surface_hover;
        visuals.widgets.hovered.weak_bg_fill = self.surface_hover;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, self.edge_strong);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, self.text);
        visuals.widgets.hovered.corner_radius = radius;
        visuals.widgets.hovered.expansion = 0.0;

        visuals.widgets.active.bg_fill = self.accent_subtle;
        visuals.widgets.active.weak_bg_fill = self.accent_subtle;
        visuals.widgets.active.bg_stroke = Stroke::new(1.0, self.accent);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0, self.text);
        visuals.widgets.active.corner_radius = radius;
        visuals.widgets.active.expansion = 0.0;

        visuals.widgets.open.bg_fill = self.surface_hover;
        visuals.widgets.open.weak_bg_fill = self.surface_hover;
        visuals.widgets.open.bg_stroke = Stroke::new(1.0, self.edge_strong);
        visuals.widgets.open.fg_stroke = Stroke::new(1.0, self.text);
        visuals.widgets.open.corner_radius = radius;

        visuals
    }

    pub fn hairline(self) -> Stroke {
        Stroke::new(1.0, self.edge)
    }

    pub fn card_frame(self) -> Frame {
        Frame::new()
            .fill(self.surface)
            .stroke(Stroke::new(1.0, self.edge))
            .corner_radius(CornerRadius::same(RADIUS_MD))
            .inner_margin(Margin::same(14))
    }

    pub fn input_frame(self) -> Frame {
        Frame::new()
            .fill(self.base)
            .stroke(Stroke::new(1.0, self.edge))
            .corner_radius(CornerRadius::same(RADIUS_MD))
            .inner_margin(Margin::symmetric(8, 5))
    }
}

/// Crisp neutral Teatime brand mark (`>_`).
pub fn mark(ui: &mut Ui, chrome: Chrome, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::drag());
    let bg = if chrome.dark {
        Color32::from_rgb(36, 39, 46)
    } else {
        Color32::from_rgb(24, 26, 31)
    };
    let fg = Color32::from_rgb(236, 239, 244);
    let corner = (size * 0.24).round().clamp(4.0, 9.0) as u8;
    ui.painter().rect_filled(rect, corner, bg);
    ui.painter().rect_stroke(
        rect,
        corner,
        Stroke::new(1.0, chrome.edge_strong),
        StrokeKind::Inside,
    );
    ui.painter().text(
        pos2(rect.center().x, rect.center().y - 0.5),
        Align2::CENTER_CENTER,
        "›_",
        FontId::monospace(size * 0.56),
        fg,
    );
    response
}

pub fn draw_hairline_bottom(ui: &Ui, rect: Rect, color: Color32) {
    ui.painter()
        .hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, color));
}

pub fn draw_hairline_top(ui: &Ui, rect: Rect, color: Color32) {
    ui.painter()
        .hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, color));
}

pub fn draw_hairline_left(ui: &Ui, rect: Rect, color: Color32) {
    ui.painter()
        .vline(rect.left() + 0.5, rect.y_range(), Stroke::new(1.0, color));
}

pub fn draw_hairline_right(ui: &Ui, rect: Rect, color: Color32) {
    ui.painter()
        .vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, color));
}

pub fn status_dot(ui: &mut Ui, color: Color32, diameter: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(diameter, diameter), Sense::hover());
    ui.painter()
        .circle_filled(rect.center(), diameter * 0.5, color);
}

pub fn primary_button(chrome: Chrome, label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).color(Color32::WHITE).strong())
        .fill(chrome.accent)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(RADIUS_MD))
}

pub fn secondary_button(chrome: Chrome, label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).color(chrome.text))
        .fill(chrome.surface)
        .stroke(Stroke::new(1.0, chrome.edge))
        .corner_radius(CornerRadius::same(RADIUS_MD))
}

pub fn destructive_button(chrome: Chrome, label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).color(chrome.status_danger).strong())
        .fill(chrome.danger_subtle)
        .stroke(Stroke::new(1.0, chrome.status_danger.gamma_multiply(0.55)))
        .corner_radius(CornerRadius::same(RADIUS_MD))
}

pub fn menu_item(ui: &mut Ui, chrome: Chrome, label: &str, shortcut: Option<&str>) -> bool {
    menu_row(
        ui,
        chrome,
        label,
        shortcut,
        chrome.text,
        chrome.surface_hover,
    )
}

pub fn menu_item_destructive(
    ui: &mut Ui,
    chrome: Chrome,
    label: &str,
    shortcut: Option<&str>,
) -> bool {
    menu_row(
        ui,
        chrome,
        label,
        shortcut,
        chrome.status_danger,
        chrome.danger_subtle,
    )
}

fn menu_row(
    ui: &mut Ui,
    chrome: Chrome,
    label: &str,
    shortcut: Option<&str>,
    label_color: Color32,
    hover_fill: Color32,
) -> bool {
    const PADDING: f32 = 8.0;
    const SHORTCUT_GAP: f32 = 16.0;
    let label = ui.painter().layout_no_wrap(
        label.into(),
        FontId::proportional(UI_TEXT_SIZE),
        label_color,
    );
    let shortcut = shortcut.map(|hint| {
        ui.painter()
            .layout_no_wrap(hint.into(), FontId::proportional(13.0), chrome.text)
    });
    let width = label.size().x
        + 2.0 * PADDING
        + shortcut
            .as_ref()
            .map_or(0.0, |hint| SHORTCUT_GAP + hint.size().x);
    // The menu's justified layout fills each row to the widest item after sizing.
    let (rect, response) =
        ui.allocate_at_least(vec2(width, 26.0_f32.max(label.size().y)), Sense::click());
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(rect, CornerRadius::ZERO, hover_fill);
    }
    painter.galley(
        pos2(
            rect.left() + PADDING,
            rect.center().y - label.size().y * 0.5,
        ),
        label,
        label_color,
    );
    if let Some(hint) = shortcut {
        painter.galley(
            pos2(
                rect.right() - PADDING - hint.size().x,
                rect.center().y - hint.size().y * 0.5,
            ),
            hint,
            chrome.text,
        );
    }
    response.clicked()
}

pub fn menu_divider(ui: &mut Ui, chrome: Chrome) {
    ui.add_space(3.0);
    let (rect, _) = ui.allocate_at_least(vec2(0.0, 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0, chrome.edge),
    );
    ui.add_space(3.0);
}

pub struct ModalOutcome {
    pub dismissed: bool,
}

/// Consistent modern centered modal shell with translucent backdrop scrim,
/// Escape/backdrop dismissal, structured header, and clean elevated card.
pub fn modal_shell(
    ctx: &egui::Context,
    id: &str,
    chrome: Chrome,
    title: &str,
    subtitle: Option<&str>,
    width: f32,
    body: impl FnOnce(&mut Ui),
) -> ModalOutcome {
    let screen = ctx.content_rect();
    let mut dismissed = false;

    // Translucent backdrop scrim that blocks clicks to underlying terminals.
    egui::Area::new(egui::Id::unique((id, "scrim")))
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let response = ui.allocate_rect(screen, Sense::click());
            ui.painter().rect_filled(screen, 0, chrome.scrim);
            if response.clicked() {
                dismissed = true;
            }
        });

    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        dismissed = true;
    }

    let modal_width = width.min((screen.width() - 32.0).max(260.0));
    egui::Area::new(egui::Id::unique((id, "card")))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            Frame::new()
                .fill(chrome.surface_raised)
                .stroke(Stroke::new(1.0, chrome.edge_strong))
                .corner_radius(CornerRadius::ZERO)
                .inner_margin(Margin::same(20))
                .show(ui, |ui| {
                    ui.set_width(modal_width);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(title).heading().strong().color(chrome.text));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("×").size(15.0).color(chrome.text_muted),
                                    )
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(Stroke::NONE)
                                    .min_size(vec2(24.0, 24.0)),
                                )
                                .on_hover_text("Close (Esc)")
                                .clicked()
                            {
                                dismissed = true;
                            }
                        });
                    });
                    if let Some(sub) = subtitle {
                        ui.add_space(3.0);
                        ui.label(RichText::new(sub).color(chrome.text_muted));
                    }
                    ui.add_space(12.0);
                    let (sep, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().hline(
                        sep.x_range(),
                        sep.center().y,
                        Stroke::new(1.0, chrome.edge),
                    );
                    ui.add_space(12.0);
                    body(ui);
                });
        });

    ModalOutcome { dismissed }
}

pub fn section_heading(ui: &mut Ui, chrome: Chrome, title: &str) {
    ui.label(
        RichText::new(title.to_uppercase())
            .size(10.5)
            .strong()
            .color(chrome.text_faint),
    );
    ui.add_space(4.0);
}

pub(super) fn responsive_row<R>(
    ui: &mut Ui,
    min_widths: [f32; 2],
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui) -> R,
) -> R {
    let [left_min, right_min] = min_widths;
    let left_width = ui.available_width() - right_min - ui.spacing().item_spacing.x;
    if left_width >= left_min {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_max_width(left_width);
                left(ui);
            });
            ui.with_layout(Layout::right_to_left(Align::Center), right)
                .inner
        })
        .inner
    } else {
        left(ui);
        ui.horizontal_wrapped(right).inner
    }
}

pub(super) fn setting_row(
    ui: &mut Ui,
    chrome: Chrome,
    title: &str,
    description: &str,
    control_width: f32,
    control: impl FnOnce(&mut Ui),
) {
    let label = |ui: &mut Ui| {
        ui.label(RichText::new(title).size(13.5).color(chrome.text));
        if !description.is_empty() {
            ui.label(
                RichText::new(description)
                    .size(12.0)
                    .color(chrome.text_muted),
            );
        }
    };
    responsive_row(ui, [160.0, control_width], label, control);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn max_channel_spread(c: Color32) -> u8 {
        let max = c.r().max(c.g()).max(c.b());
        let min = c.r().min(c.g()).min(c.b());
        max - min
    }

    fn contrast_ratio(a: Color32, b: Color32) -> f32 {
        let l1 = relative_luminance(a);
        let l2 = relative_luminance(b);
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    }

    #[test]
    fn terminal_glyph_coverage_follows_terminal_palette_across_chrome_changes() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.25);
        let light = crate::config::fallback_theme(false);
        let mut inverted = light.clone();
        std::mem::swap(&mut inverted.foreground, &mut inverted.background);
        let light_transfer = terminal_text_transfer(light);
        let dark_transfer = terminal_text_transfer(&inverted);
        assert_eq!(
            light_transfer,
            FontColorTransferFunction::LIGHT_MODE_DEFAULT
        );
        assert_eq!(dark_transfer, FontColorTransferFunction::DARK_MODE_DEFAULT);

        let coverage = |dark, transfer| {
            Chrome::new(dark).apply(&ctx, transfer);
            let mut coverage = Vec::new();
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let galley = ui.painter().layout_no_wrap(
                    "M".into(),
                    FontId::monospace(16.0),
                    Color32::WHITE,
                );
                let uv = galley.rows[0].glyphs[0].uv_rect;
                let atlas = ui.fonts(|fonts| fonts.image());
                for y in usize::from(uv.min[1])..usize::from(uv.max[1]) {
                    for x in usize::from(uv.min[0])..usize::from(uv.max[0]) {
                        coverage.push(atlas[(x, y)].a());
                    }
                }
            });
            output.textures_delta.clear();
            coverage
        };
        let light_on_dark_chrome = coverage(true, light_transfer);
        let dark_on_dark_chrome = coverage(true, dark_transfer);
        assert!(
            light_on_dark_chrome
                .iter()
                .zip(&dark_on_dark_chrome)
                .any(|(light, dark)| dark > light)
        );
        assert_eq!(light_on_dark_chrome, coverage(false, light_transfer));
        assert_eq!(dark_on_dark_chrome, coverage(false, dark_transfer));
    }

    #[test]
    fn neutral_chrome_has_no_warm_or_green_tint() {
        for dark in [true, false] {
            let chrome = Chrome::new(dark);
            for neutral in [
                chrome.base,
                chrome.surface,
                chrome.surface_raised,
                chrome.surface_hover,
                chrome.edge,
            ] {
                assert!(
                    max_channel_spread(neutral) <= 18,
                    "neutral color {neutral:?} has excessive chromatic tint"
                );
                // Ensure no warm yellow/beige or green bias (green should not exceed blue).
                assert!(
                    neutral.g() <= neutral.b(),
                    "neutral surface {neutral:?} has green/yellow tint"
                );
            }
        }
    }

    #[test]
    fn neutral_chrome_maintains_wcag_aa_contrast() {
        for dark in [true, false] {
            let chrome = Chrome::new(dark);
            assert!(
                contrast_ratio(chrome.text, chrome.base) >= 10.0,
                "primary text contrast too low (dark={dark})"
            );
            assert!(
                contrast_ratio(chrome.text, chrome.surface) >= 9.0,
                "surface text contrast too low (dark={dark})"
            );
            assert!(
                contrast_ratio(chrome.text_muted, chrome.surface) >= 4.5,
                "muted text contrast below WCAG AA (dark={dark})"
            );
        }
    }
}
