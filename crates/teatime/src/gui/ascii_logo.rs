use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Frame, Layout, Margin, Sense, Shape, Stroke, Ui,
    pos2, vec2,
};

use crate::config::{Rgb, Theme};

use super::{
    terminal::rgb,
    theme::{Chrome, RADIUS_LG, RADIUS_SM},
};

const ROWS: usize = 38;
const COLS: usize = 82;
const CELLS: usize = ROWS * COLS;
const MAX_RIPPLES: usize = 4;
const RIPPLE_LIFETIME: f32 = 1.8;
const FRAME_INTERVAL: Duration = Duration::from_millis(16);

// 82 cols x 38 rows matching www/ascii-logo.js (sampled from teatime-animated.webp).
// '#' = teapot body/handle/lid/spout, '>' = static prompt chevron, '_' = blinking cursor bar.
const MASK_ROWS: [&str; ROWS] = [
    "                                                                                  ",
    "                                                                                  ",
    "                                                                                  ",
    "                                                                                  ",
    "                                                                                  ",
    "                                                                                  ",
    "                                      #######                                     ",
    "                                     #########                                    ",
    "                                    ###########                                   ",
    "                                    ###########                                   ",
    "                                     #########                                    ",
    "                                ####################                              ",
    "                            ############################                          ",
    "                         #################################                        ",
    "                        ###################################                       ",
    "        #########       ###################################              #######  ",
    "     ###############    ###################################           ############",
    "   ##########################################################        ##########   ",
    "  #########  ##################################################     #########     ",
    " #######        ################################################   #########      ",
    "#######          ###########################################################      ",
    "######          ##########>################################################       ",
    "######         ###########>>>>>############################################       ",
    "######         #############>>>>>>########################################        ",
    "#######       #################>>>>#######################################        ",
    " #######      ###############>>>>>>######################################         ",
    "  #######     ############>>>>>>#########################################         ",
    "   ########   ###########>>>>########___________########################          ",
    "    #################################___________#######################           ",
    "     #################################################################            ",
    "       #############################################################              ",
    "         ########################################################                 ",
    "             ##################################################                   ",
    "                   ###########################################                    ",
    "                    ########################################                      ",
    "                      #####################################                       ",
    "                       ###################################                        ",
    "                        ################################                          ",
];

const BODY_RAMP: &[char] = &[' ', '.', ':', '-', '=', '+', '*', '#', '%', '@'];
const RIM_RAMP: &[char] = &['+', '*', '#', '%', '@', 'W', 'M', '#'];
const STEAM_RAMP: &[char] = &[' ', '.', '\'', ',', ':', '~', '(', ')', 's', 'S'];
const PROMPT_CHEVRON_CHARS: &[char] = &['>', '>', '>', '»', '>'];

#[derive(Clone, Copy, PartialEq, Eq)]
enum CellKind {
    Empty,
    Body,
    Chevron,
    Cursor,
}

struct Geometry {
    kind: Vec<CellKind>,
    edge_dist: Vec<f32>,
    prompt_dist: Vec<f32>,
    cursor_dist: Vec<f32>,
    dome_shade: Vec<f32>,
}

fn geometry() -> &'static Geometry {
    static GEOMETRY: OnceLock<Geometry> = OnceLock::new();
    GEOMETRY.get_or_init(build_geometry)
}

fn build_geometry() -> Geometry {
    let mut kind = vec![CellKind::Empty; CELLS];
    let mut edge_dist = vec![9999.0_f32; CELLS];
    let mut prompt_dist = vec![9999.0_f32; CELLS];
    let mut cursor_dist = vec![9999.0_f32; CELLS];
    let mut dome_shade = vec![0.0_f32; CELLS];

    let mut edge_queue = VecDeque::with_capacity(CELLS);
    let mut prompt_queue = VecDeque::with_capacity(256);
    let mut cursor_queue = VecDeque::with_capacity(64);

    for (r, row) in MASK_ROWS.iter().enumerate() {
        for (c, ch) in row.bytes().take(COLS).enumerate() {
            let idx = r * COLS + c;
            kind[idx] = match ch {
                b'#' => CellKind::Body,
                b'>' => CellKind::Chevron,
                b'_' => CellKind::Cursor,
                _ => CellKind::Empty,
            };
            if kind[idx] == CellKind::Empty {
                edge_dist[idx] = 0.0;
                edge_queue.push_back(idx);
            }
            if matches!(kind[idx], CellKind::Chevron | CellKind::Cursor) {
                prompt_dist[idx] = 0.0;
                prompt_queue.push_back(idx);
            }
            if kind[idx] == CellKind::Cursor {
                cursor_dist[idx] = 0.0;
                cursor_queue.push_back(idx);
            }
        }
    }

    run_bfs(&mut edge_dist, &mut edge_queue);
    run_bfs(&mut prompt_dist, &mut prompt_queue);
    run_bfs(&mut cursor_dist, &mut cursor_queue);

    // Sculptural 3D lighting across the teapot (light from upper-left).
    let cx = 41.5_f32;
    let cy = 22.5_f32;
    for r in 0..ROWS {
        for c in 0..COLS {
            let idx = r * COLS + c;
            if kind[idx] == CellKind::Empty {
                continue;
            }
            let nx = (c as f32 - cx) / 28.0;
            let ny = (r as f32 - cy) / 14.5;
            let light = (0.56 - nx * 0.24 - ny * 0.34).clamp(0.08, 1.0);
            let lid_boost = if (11..=15).contains(&r) && (22..=60).contains(&c) {
                0.16
            } else {
                0.0
            };
            let knob_boost = if (6..=10).contains(&r) { 0.22 } else { 0.0 };
            let prompt_mask = (1.0 - prompt_dist[idx] / 5.5).clamp(0.0, 1.0) * 0.22;
            dome_shade[idx] = (light + lid_boost + knob_boost - prompt_mask).clamp(0.08, 1.0);
        }
    }

    Geometry {
        kind,
        edge_dist,
        prompt_dist,
        cursor_dist,
        dome_shade,
    }
}

fn run_bfs(dist: &mut [f32], queue: &mut VecDeque<usize>) {
    const DIRS: [(isize, isize, f32); 8] = [
        (-1, 0, 1.0),
        (1, 0, 1.0),
        (0, -1, 0.62),
        (0, 1, 0.62),
        (-1, -1, 1.18),
        (-1, 1, 1.18),
        (1, -1, 1.18),
        (1, 1, 1.18),
    ];
    while let Some(cur) = queue.pop_front() {
        let r = (cur / COLS) as isize;
        let c = (cur % COLS) as isize;
        let d0 = dist[cur];
        for (dr, dc, cost) in DIRS {
            let nr = r + dr;
            let nc = c + dc;
            if nr < 0 || nr >= ROWS as isize || nc < 0 || nc >= COLS as isize {
                continue;
            }
            let nidx = nr as usize * COLS + nc as usize;
            let nd = d0 + cost;
            if nd < dist[nidx] {
                dist[nidx] = nd;
                queue.push_back(nidx);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct LogoPalette {
    is_light: bool,
    stage_bg: Color32,
    body_low: [u8; 3],
    body_mid: [u8; 3],
    body_high: [u8; 3],
    rim: [u8; 3],
    prompt: [u8; 3],
    prompt_core: [u8; 3],
    steam: [u8; 3],
    pointer_tint: [u8; 3],
}

impl LogoPalette {
    fn for_theme(theme: &Theme) -> Self {
        let stage_bg = rgb(theme.background);
        match theme.name.to_ascii_lowercase().as_str() {
            "juniper" => Self {
                is_light: false,
                stage_bg,
                body_low: [34, 62, 56],
                body_mid: [76, 134, 114],
                body_high: [160, 228, 198],
                rim: [196, 245, 222],
                prompt: [46, 242, 92],
                prompt_core: [176, 255, 194],
                steam: [160, 228, 198],
                pointer_tint: [226, 183, 121],
            },
            "obsidian" => Self {
                is_light: false,
                stage_bg,
                body_low: [38, 46, 62],
                body_mid: [88, 124, 178],
                body_high: [168, 206, 255],
                rim: [210, 232, 255],
                prompt: [46, 242, 92],
                prompt_core: [186, 255, 204],
                steam: [145, 188, 248],
                pointer_tint: [91, 155, 248],
            },
            "ember" => Self {
                is_light: false,
                stage_bg,
                body_low: [64, 46, 40],
                body_mid: [158, 112, 84],
                body_high: [246, 186, 137],
                rim: [255, 224, 192],
                prompt: [94, 242, 112],
                prompt_core: [204, 255, 196],
                steam: [246, 186, 137],
                pointer_tint: [244, 135, 117],
            },
            "porcelain" => Self {
                is_light: true,
                stage_bg,
                body_low: [120, 148, 136],
                body_mid: [45, 92, 76],
                body_high: [19, 48, 39],
                rim: [12, 34, 27],
                prompt: [16, 168, 62],
                prompt_core: [12, 128, 46],
                steam: [56, 110, 92],
                pointer_tint: [35, 100, 82],
            },
            _ => Self::derived(theme),
        }
    }

    fn derived(theme: &Theme) -> Self {
        let bg = rgb_array(theme.background);
        let fg = rgb_array(theme.foreground);
        let accent = rgb_array(theme.cursor);
        let green = rgb_array(theme.palette[2]);
        let is_light = luminance(bg) > luminance(fg);
        if is_light {
            Self {
                is_light: true,
                stage_bg: rgb(theme.background),
                body_low: mix_rgb(bg, accent, 0.35),
                body_mid: mix_rgb(fg, accent, 0.45),
                body_high: mix_rgb(fg, [14, 18, 26], 0.35),
                rim: mix_rgb(fg, [0, 0, 0], 0.45),
                prompt: mix_rgb(green, [16, 168, 62], 0.55),
                prompt_core: mix_rgb(green, [12, 128, 46], 0.65),
                steam: mix_rgb(bg, accent, 0.6),
                pointer_tint: accent,
            }
        } else {
            Self {
                is_light: false,
                stage_bg: rgb(theme.background),
                body_low: mix_rgb(bg, accent, 0.24),
                body_mid: mix_rgb(bg, accent, 0.58),
                body_high: mix_rgb(accent, fg, 0.55),
                rim: mix_rgb(fg, [255, 255, 255], 0.35),
                prompt: mix_rgb(green, [46, 242, 92], 0.65),
                prompt_core: mix_rgb(green, [186, 255, 204], 0.72),
                steam: mix_rgb(accent, fg, 0.4),
                pointer_tint: accent,
            }
        }
    }
}

fn rgb_array(color: Rgb) -> [u8; 3] {
    color.0
}

fn luminance([r, g, b]: [u8; 3]) -> f32 {
    0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn mix_rgb(c1: [u8; 3], c2: [u8; 3], t: f32) -> [u8; 3] {
    let k = t.clamp(0.0, 1.0);
    [
        lerp(f32::from(c1[0]), f32::from(c2[0]), k).round() as u8,
        lerp(f32::from(c1[1]), f32::from(c2[1]), k).round() as u8,
        lerp(f32::from(c1[2]), f32::from(c2[2]), k).round() as u8,
    ]
}

fn rgba(color: [u8; 3], alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        color[0],
        color[1],
        color[2],
        (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

fn cursor_envelope(t: f32) -> f32 {
    // Smooth CRT phosphor blink envelope matching teatime-animated.webp's 500ms ON / 500ms OFF cadence.
    let phase = t.rem_euclid(1.0);
    if phase < 0.04 {
        phase / 0.04
    } else if phase < 0.5 {
        0.96 + 0.04 * (t * 28.0).sin()
    } else if phase < 0.64 {
        let k = (phase - 0.5) / 0.14;
        (1.0 - k).powf(2.4)
    } else {
        0.0
    }
}

struct Ripple {
    x: f32,
    y: f32,
    born: f32,
}

struct PointerState {
    x: f32,
    y: f32,
    tx: f32,
    ty: f32,
    active: bool,
    strength: f32,
}

impl Default for PointerState {
    fn default() -> Self {
        Self {
            x: -100.0,
            y: -100.0,
            tx: -100.0,
            ty: -100.0,
            active: false,
            strength: 0.0,
        }
    }
}

struct GlyphCache {
    font_size_tenths: u32,
    galleys: HashMap<char, Arc<egui::Galley>>,
    has_guillemet: bool,
    has_heavy_bar: bool,
    has_light_bar: bool,
}

impl GlyphCache {
    fn new(painter: &egui::Painter, font_size: f32) -> Self {
        let font = FontId::monospace(font_size);
        let (has_guillemet, has_heavy_bar, has_light_bar) = painter.fonts_mut(|fonts| {
            (
                fonts.has_glyphs(&font, "»"),
                fonts.has_glyphs(&font, "━"),
                fonts.has_glyphs(&font, "─"),
            )
        });
        let mut galleys = HashMap::with_capacity(32);
        let mut insert = |ch: char| {
            galleys.entry(ch).or_insert_with(|| {
                painter.layout_no_wrap(ch.to_string(), font.clone(), Color32::PLACEHOLDER)
            });
        };
        for &ch in BODY_RAMP
            .iter()
            .chain(RIM_RAMP)
            .chain(STEAM_RAMP)
            .chain(PROMPT_CHEVRON_CHARS)
            .chain(&['_', '-', '━', '─'])
        {
            if ch != ' ' {
                insert(ch);
            }
        }
        Self {
            font_size_tenths: (font_size * 10.0).round() as u32,
            galleys,
            has_guillemet,
            has_heavy_bar,
            has_light_bar,
        }
    }

    fn chevron(&self, ch: char) -> char {
        if ch == '»' && !self.has_guillemet {
            '>'
        } else {
            ch
        }
    }

    fn cursor(&self, strong: bool) -> char {
        if strong {
            if self.has_heavy_bar { '━' } else { '_' }
        } else if self.has_light_bar {
            '─'
        } else {
            '-'
        }
    }
}

pub struct AsciiLogo {
    elapsed: f32,
    last_frame: Option<Instant>,
    paused: bool,
    pointer: PointerState,
    ripples: VecDeque<Ripple>,
    cache: Option<GlyphCache>,
    shapes: Vec<Shape>,
}

impl Default for AsciiLogo {
    fn default() -> Self {
        Self::new()
    }
}

impl AsciiLogo {
    pub fn new() -> Self {
        Self {
            elapsed: 0.0,
            last_frame: None,
            paused: false,
            pointer: PointerState::default(),
            ripples: VecDeque::with_capacity(MAX_RIPPLES),
            cache: None,
            shapes: Vec::with_capacity(1400),
        }
    }

    pub fn trigger_wave(&mut self) {
        self.push_ripple(41.0, 23.0);
    }

    fn push_ripple(&mut self, x: f32, y: f32) {
        if self.ripples.len() >= MAX_RIPPLES {
            self.ripples.pop_front();
        }
        self.ripples.push_back(Ripple {
            x,
            y,
            born: self.elapsed,
        });
    }

    fn step(&mut self, now: Instant) {
        if self.paused {
            self.last_frame = None;
            return;
        }
        let dt = self
            .last_frame
            .map_or(0.0, |prev| {
                now.saturating_duration_since(prev).as_secs_f32()
            })
            .min(0.05);
        self.last_frame = Some(now);
        self.elapsed += dt;

        let p = &mut self.pointer;
        if p.active {
            let alpha = 1.0 - (-dt * 14.0).exp();
            p.x = lerp(if p.x < -50.0 { p.tx } else { p.x }, p.tx, alpha);
            p.y = lerp(if p.y < -50.0 { p.ty } else { p.y }, p.ty, alpha);
            p.strength = lerp(p.strength, 1.0, 1.0 - (-dt * 10.0).exp());
        } else {
            p.strength = lerp(p.strength, 0.0, 1.0 - (-dt * 5.0).exp());
        }

        let elapsed = self.elapsed;
        self.ripples
            .retain(|rp| elapsed - rp.born < RIPPLE_LIFETIME);
    }

    pub fn show(&mut self, ui: &mut Ui, chrome: Chrome, theme: &Theme) {
        let palette = LogoPalette::for_theme(theme);
        let now = Instant::now();
        self.step(now);

        Frame::new()
            .fill(palette.stage_bg)
            .stroke(Stroke::new(1.0, chrome.edge_strong))
            .corner_radius(CornerRadius::same(RADIUS_LG))
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                let avail_w = ui.available_width().max(260.0);
                let cell_w = (avail_w / (COLS as f32 + 2.0)).clamp(3.2, 6.2);
                let cell_h = cell_w * 1.52;
                let font_size = (cell_h * 0.92 * 10.0).round() / 10.0;
                let font_size = font_size.max(6.5);

                let canvas_w = avail_w;
                let canvas_h = (ROWS as f32 * cell_h + 6.0).ceil();

                let (rect, response) =
                    ui.allocate_exact_size(vec2(canvas_w, canvas_h), Sense::click());
                let offset_x = rect.left() + (rect.width() - COLS as f32 * cell_w) * 0.5;
                let offset_y = rect.top() + (rect.height() - ROWS as f32 * cell_h) * 0.5;

                if let Some(pos) = response.hover_pos() {
                    self.pointer.tx = (pos.x - offset_x) / cell_w;
                    self.pointer.ty = (pos.y - offset_y) / cell_h;
                    self.pointer.active = true;
                } else {
                    self.pointer.active = false;
                }

                if response.clicked()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let gx = (pos.x - offset_x) / cell_w;
                    let gy = (pos.y - offset_y) / cell_h;
                    self.push_ripple(gx, gy);
                }

                response.on_hover_cursor(egui::CursorIcon::Crosshair);

                if ui.is_rect_visible(rect) {
                    let painter = ui.painter_at(rect);
                    self.paint(
                        &painter, palette, offset_x, offset_y, cell_w, cell_h, font_size,
                    );
                }

                ui.add_space(6.0);
                let (sep, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                let sep_color = if palette.is_light {
                    Color32::from_black_alpha(26)
                } else {
                    Color32::from_white_alpha(24)
                };
                ui.painter()
                    .hline(sep.x_range(), sep.center().y, Stroke::new(1.0, sep_color));
                ui.add_space(6.0);

                let meta_text = if palette.is_light {
                    Color32::from_rgb(72, 86, 78)
                } else {
                    Color32::from_rgb(148, 160, 174)
                };
                let prompt_color =
                    Color32::from_rgb(palette.prompt[0], palette.prompt[1], palette.prompt[2]);
                let pill_fill = if palette.is_light {
                    Color32::from_black_alpha(12)
                } else {
                    Color32::from_white_alpha(14)
                };
                let pill_stroke = Stroke::new(
                    1.0,
                    if palette.is_light {
                        Color32::from_black_alpha(30)
                    } else {
                        Color32::from_white_alpha(28)
                    },
                );
                let pill_text = if palette.is_light {
                    Color32::from_rgb(24, 34, 28)
                } else {
                    Color32::from_rgb(228, 234, 242)
                };

                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(">_")
                            .monospace()
                            .size(11.5)
                            .strong()
                            .color(prompt_color),
                    );
                    let hint = if avail_w >= 440.0 {
                        format!(
                            "theme: {} · move cursor or click teapot",
                            theme.name.to_lowercase()
                        )
                    } else {
                        format!("theme: {}", theme.name.to_lowercase())
                    };
                    ui.label(
                        egui::RichText::new(hint)
                            .monospace()
                            .size(11.0)
                            .color(meta_text),
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let pause_label = if self.paused { "Play" } else { "Pause" };
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(pause_label)
                                        .monospace()
                                        .size(11.0)
                                        .color(pill_text),
                                )
                                .fill(pill_fill)
                                .stroke(pill_stroke)
                                .corner_radius(CornerRadius::same(RADIUS_SM))
                                .min_size(vec2(52.0, 22.0)),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            self.paused = !self.paused;
                            self.last_frame = (!self.paused).then(Instant::now);
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("Pulse")
                                        .monospace()
                                        .size(11.0)
                                        .color(pill_text),
                                )
                                .fill(pill_fill)
                                .stroke(pill_stroke)
                                .corner_radius(CornerRadius::same(RADIUS_SM))
                                .min_size(vec2(52.0, 22.0)),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            self.trigger_wave();
                        }
                    });
                });
            });

        if !self.paused {
            ui.ctx().request_repaint_after(FRAME_INTERVAL);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint(
        &mut self,
        painter: &egui::Painter,
        palette: LogoPalette,
        ox: f32,
        oy: f32,
        cw: f32,
        ch: f32,
        font_size: f32,
    ) {
        let size_key = (font_size * 10.0).round() as u32;
        if self
            .cache
            .as_ref()
            .is_none_or(|cache| cache.font_size_tenths != size_key)
        {
            self.cache = Some(GlyphCache::new(painter, font_size));
        }
        let Some(cache) = self.cache.as_ref() else {
            return;
        };

        let geo = geometry();
        let t = self.elapsed;
        let cursor_env = cursor_envelope(t);
        let settle_wave = (0.65 + (t / 0.55) * 0.35).clamp(0.65, 1.0);
        let p = &self.pointer;

        self.shapes.clear();

        let push_glyph =
            |shapes: &mut Vec<Shape>, glyph: char, cx: f32, cy: f32, color: Color32| {
                if let Some(galley) = cache.galleys.get(&glyph) {
                    let size = galley.size();
                    shapes.push(Shape::galley(
                        pos2(cx - size.x * 0.5, cy - size.y * 0.5),
                        Arc::clone(galley),
                        color,
                    ));
                }
            };

        // 1. Subtle rising ASCII steam from spout tip (col ~78, row 15) & lid (col ~41, row 6).
        for r in 0..17 {
            let rf = r as f32;
            for c in 28..COLS {
                let idx = r * COLS + c;
                if geo.kind[idx] != CellKind::Empty {
                    continue;
                }
                let cf = c as f32;
                let mut steam_val = 0.0_f32;

                if r <= 15 && c >= 64 {
                    let height_above_spout = 15.2 - rf;
                    let sway = (rf * 0.42 + t * 2.35).sin() * (1.2 + height_above_spout * 0.16)
                        + (rf * 0.25 + t * 1.4).cos() * 0.85;
                    let ptr_wind = if p.strength > 0.02 {
                        let dpx = cf - p.x;
                        let dpy = rf - p.y;
                        (dpx / 14.0).clamp(-1.8, 1.8)
                            * (-(dpx * dpx * 0.012 + dpy * dpy * 0.04)).exp()
                            * p.strength
                            * 2.6
                    } else {
                        0.0
                    };
                    let plume_center = 78.2 - height_above_spout * 0.22 + sway + ptr_wind;
                    let spread = 1.85 + height_above_spout * 0.28;
                    let dx = (cf - plume_center) / spread;
                    let vertical_fade = (height_above_spout / 1.8).clamp(0.0, 1.0)
                        * (1.0 - height_above_spout / 16.0).clamp(0.0, 1.0);
                    let curl_noise = 0.6
                        + 0.4
                            * (rf * 0.72 + t * 3.8 + cf * 0.28).sin()
                            * (rf * 0.35 - t * 2.1).cos();
                    let spout_steam = (-dx * dx * 1.35).exp() * vertical_fade * curl_noise;
                    steam_val = steam_val.max(spout_steam);
                }

                if r <= 6 && (34..=49).contains(&c) {
                    let h_lid = 6.2 - rf;
                    let sway2 = (rf * 0.65 + t * 1.9 + 1.4).sin() * (0.9 + h_lid * 0.2);
                    let dx2 = (cf - (41.0 + sway2)) / (2.0 + h_lid * 0.35);
                    let fade2 = (h_lid / 1.4).clamp(0.0, 1.0) * (1.0 - h_lid / 6.5).clamp(0.0, 1.0);
                    let curl2 = 0.55 + 0.45 * (rf * 0.9 + t * 3.1 - cf * 0.35).sin();
                    let lid_steam = (-dx2 * dx2 * 1.55).exp() * fade2 * curl2 * 0.68;
                    steam_val = steam_val.max(lid_steam);
                }

                if steam_val > 0.12 {
                    let ramp_idx = ((steam_val * (STEAM_RAMP.len() - 1) as f32).floor() as usize)
                        .clamp(1, STEAM_RAMP.len() - 1);
                    let glyph = STEAM_RAMP[ramp_idx];
                    let alpha = (steam_val * 0.82 * settle_wave).clamp(0.0, 0.85);
                    push_glyph(
                        &mut self.shapes,
                        glyph,
                        ox + (cf + 0.5) * cw,
                        oy + (rf + 0.5) * ch,
                        rgba(palette.steam, alpha),
                    );
                }
            }
        }

        // 2. Teapot body + glowing `>_` prompt.
        for r in 6..ROWS {
            let rf = r as f32;
            for c in 0..COLS {
                let idx = r * COLS + c;
                let cell_kind = geo.kind[idx];
                if cell_kind == CellKind::Empty {
                    continue;
                }
                let cf = c as f32;
                let px = ox + (cf + 0.5) * cw;
                let py = oy + (rf + 0.5) * ch;

                let mut energy = 0.0_f32;
                if p.strength > 0.01 {
                    let dx = (cf - p.x) * 0.58;
                    let dy = rf - p.y;
                    energy += (-(dx * dx + dy * dy) / 26.0).exp() * p.strength;
                }
                for rp in &self.ripples {
                    let age = t - rp.born;
                    let radius = age * 28.0;
                    let dx = (cf - rp.x) * 0.58;
                    let dy = rf - rp.y;
                    let dist = (dx * dx + dy * dy).sqrt();
                    let ring =
                        (-((dist - radius) * 0.48).powi(2)).exp() * (1.0 - age / 1.7).max(0.0);
                    energy += ring * 1.15;
                }

                match cell_kind {
                    CellKind::Body => {
                        let is_rim = geo.edge_dist[idx] <= 1.45;
                        let w1 = (cf * 0.13 - t * 1.55 + rf * 0.18).sin();
                        let w2 = (rf * 0.26 - cf * 0.07 + t * 1.05).cos();
                        let w3 = ((cf + rf) * 0.09 - t * 0.72).sin();
                        let wave = (w1 * 0.45 + w2 * 0.35 + w3 * 0.2) * 0.5 + 0.5;

                        let mut lum = geo.dome_shade[idx] * 0.64 + wave * 0.34;
                        if is_rim {
                            let rim_sweep = 0.5 + 0.5 * (cf * 0.18 - rf * 0.22 - t * 1.85).sin();
                            lum = (0.72 + rim_sweep * 0.28).clamp(0.7, 1.0);
                        }
                        lum = (lum + energy * 0.42).clamp(0.12, 1.0);

                        let glyph = if is_rim {
                            let r_idx = ((lum * (RIM_RAMP.len() - 1) as f32).floor() as usize)
                                .min(RIM_RAMP.len() - 1);
                            RIM_RAMP[r_idx]
                        } else {
                            let b_idx = ((lum * (BODY_RAMP.len() - 1) as f32).floor() as usize)
                                .clamp(1, BODY_RAMP.len() - 1);
                            BODY_RAMP[b_idx]
                        };

                        let mut color = if is_rim {
                            mix_rgb(palette.body_high, palette.rim, 0.45 + 0.55 * wave)
                        } else if lum < 0.5 {
                            mix_rgb(palette.body_low, palette.body_mid, lum * 2.0)
                        } else {
                            mix_rgb(palette.body_mid, palette.body_high, (lum - 0.5) * 2.0)
                        };

                        let p_glow = (1.0 - geo.prompt_dist[idx] / 4.2).clamp(0.0, 1.0);
                        let c_glow =
                            (1.0 - geo.cursor_dist[idx] / 4.4).clamp(0.0, 1.0) * cursor_env;
                        let bounce = (p_glow * 0.28 + c_glow * 0.34).clamp(0.0, 0.55);
                        if bounce > 0.02 {
                            color = mix_rgb(color, palette.prompt, bounce);
                        }
                        if energy > 0.05 {
                            color = mix_rgb(
                                color,
                                palette.pointer_tint,
                                (energy * 0.55).clamp(0.0, 0.72),
                            );
                        }

                        let alpha = if is_rim {
                            0.98
                        } else {
                            (0.56 + lum * 0.44).clamp(0.52, 0.96)
                        } * settle_wave;
                        push_glyph(&mut self.shapes, glyph, px, py, rgba(color, alpha));
                    }
                    CellKind::Chevron => {
                        let pulse = 0.88 + 0.12 * (t * 2.6 + cf * 0.22 - rf * 0.3).sin();
                        let color = mix_rgb(
                            palette.prompt,
                            palette.prompt_core,
                            ((pulse - 0.8) * 2.4 + energy * 0.4).clamp(0.0, 1.0),
                        );
                        let char_idx = ((t * 1.3 + cf * 0.5 + rf).sin().abs()
                            * PROMPT_CHEVRON_CHARS.len() as f32)
                            .floor() as usize
                            % PROMPT_CHEVRON_CHARS.len();
                        let raw_glyph = if energy > 0.45 {
                            '»'
                        } else {
                            PROMPT_CHEVRON_CHARS[char_idx]
                        };
                        let glyph = cache.chevron(raw_glyph);

                        // Soft CRT phosphor halo behind the glowing chevron.
                        let halo_alpha = if palette.is_light { 0.08 } else { 0.14 };
                        self.shapes.push(Shape::circle_filled(
                            pos2(px, py),
                            ch * 0.72,
                            rgba(palette.prompt, halo_alpha),
                        ));
                        push_glyph(&mut self.shapes, glyph, px, py, rgba(color, 1.0));
                    }
                    CellKind::Cursor => {
                        if cursor_env > 0.04 {
                            let color = mix_rgb(
                                palette.prompt,
                                palette.prompt_core,
                                (cursor_env * 0.42 + energy * 0.35).clamp(0.0, 1.0),
                            );
                            let glyph = cache.cursor(cursor_env > 0.45);
                            let halo_alpha =
                                (if palette.is_light { 0.08 } else { 0.15 }) * cursor_env;
                            self.shapes.push(Shape::circle_filled(
                                pos2(px, py),
                                ch * 0.76,
                                rgba(palette.prompt, halo_alpha),
                            ));
                            push_glyph(
                                &mut self.shapes,
                                glyph,
                                px,
                                py,
                                rgba(color, cursor_env.clamp(0.0, 1.0)),
                            );
                        } else {
                            let wave = 0.5 + 0.5 * (cf * 0.14 - t * 1.5 + rf * 0.2).sin();
                            let color = mix_rgb(palette.body_low, palette.body_mid, wave * 0.55);
                            let glyph = BODY_RAMP[2 + (wave * 2.0).floor() as usize];
                            push_glyph(&mut self.shapes, glyph, px, py, rgba(color, 0.58));
                        }
                    }
                    CellKind::Empty => {}
                }
            }
        }

        painter.extend(self.shapes.drain(..));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn mask_dimensions_and_geometry_invariants_hold() {
        for (idx, row) in MASK_ROWS.iter().enumerate() {
            assert_eq!(row.len(), COLS, "row {idx} width mismatch");
        }
        let geo = geometry();
        assert_eq!(geo.kind.len(), CELLS);
        assert!(geo.kind.contains(&CellKind::Body));
        assert!(geo.kind.contains(&CellKind::Chevron));
        assert!(geo.kind.contains(&CellKind::Cursor));
        for idx in 0..CELLS {
            if geo.kind[idx] != CellKind::Empty {
                assert!(geo.edge_dist[idx] > 0.0);
                assert!((0.08..=1.0).contains(&geo.dome_shade[idx]));
            }
        }
    }

    #[test]
    fn cursor_envelope_blinks_and_decays_within_bounds() {
        assert_eq!(cursor_envelope(0.0), 0.0);
        assert!(cursor_envelope(0.25) > 0.9);
        assert!(cursor_envelope(0.55) > 0.0 && cursor_envelope(0.55) < 1.0);
        assert_eq!(cursor_envelope(0.8), 0.0);
        assert_eq!(cursor_envelope(1.8), 0.0);
    }

    #[test]
    fn ripples_are_bounded_and_palettes_resolve_for_all_builtins() {
        let mut logo = AsciiLogo::new();
        for _ in 0..10 {
            logo.trigger_wave();
        }
        assert_eq!(logo.ripples.len(), MAX_RIPPLES);

        let config = Config::default();
        for theme in config.themes() {
            let palette = LogoPalette::for_theme(theme);
            assert_eq!(palette.stage_bg, rgb(theme.background));
        }
    }
}
