//! Xft overrides the Fontconfig defaults. Only a single untransformed X11
//! output can establish a mapping from framebuffer texels to panel pixels.
use eframe::egui::{self, Rect, pos2, vec2};
use x11rb::{
    connection::Connection as _,
    protocol::{
        randr::{ConnectionExt as _, NotifyMask, Rotation, SetConfig},
        render::{SubPixel, Transform},
    },
    resource_manager::{Database, new_from_resource_manager},
    rust_connection::RustConnection,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(i32)]
pub(super) enum Hint {
    None,
    #[default]
    Light,
    Medium,
    Full,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(i32)]
pub(super) enum Mask {
    #[default]
    Gray,
    Rgb,
    Bgr,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Settings {
    pub hint: Hint,
    pub mask: Mask,
}

#[derive(Clone, Copy, Default)]
struct Preferences {
    hint: Hint,
    order: Option<Mask>,
}

unsafe extern "C" {
    fn teatime_preferences(hint: *mut i32, order: *mut i32);
}

impl Preferences {
    fn system() -> Self {
        let (mut hint, mut order) = (1, -1);
        // SAFETY: two distinct writable integers, no retained pointers.
        unsafe { teatime_preferences(&mut hint, &mut order) };
        Self {
            hint: match hint {
                0 => Hint::None,
                2 => Hint::Medium,
                3 => Hint::Full,
                _ => Hint::Light,
            },
            order: match order {
                1 => Some(Mask::Rgb),
                2 => Some(Mask::Bgr),
                -1 => None,
                _ => Some(Mask::Gray),
            },
        }
    }

    fn xft(&mut self, db: &Database) {
        self.hint = match db.get_string("Xft.hintstyle", "") {
            _ if db.get_bool("Xft.hinting", "") == Some(false) => Hint::None,
            Some("hintnone" | "0") => Hint::None,
            Some("hintslight" | "1") => Hint::Light,
            Some("hintmedium" | "2") => Hint::Medium,
            Some("hintfull" | "3") => Hint::Full,
            _ => self.hint,
        };
        self.order = match db.get_string("Xft.rgba", "") {
            _ if db.get_bool("Xft.antialias", "") == Some(false) => Some(Mask::Gray),
            Some("rgb") => Some(Mask::Rgb),
            Some("bgr") => Some(Mask::Bgr),
            Some(_) => Some(Mask::Gray),
            None => self.order,
        };
    }
}

struct Output {
    bounds: Rect,
    order: Option<Mask>,
    direct: bool,
}

fn identity(t: Transform) -> bool {
    [t.matrix11, t.matrix22, t.matrix33] == [65536; 3]
        && [
            t.matrix12, t.matrix13, t.matrix21, t.matrix23, t.matrix31, t.matrix32,
        ] == [0; 6]
}

struct Screen {
    connection: RustConnection,
    root: u32,
}

impl Screen {
    fn open() -> Option<Self> {
        if super::super::integration::is_wayland() || std::env::var_os("WAYLAND_SOCKET").is_some() {
            return None;
        }
        let (connection, screen) = x11rb::connect(None).ok()?;
        let root = connection.setup().roots.get(screen)?.root;
        connection.randr_query_version(1, 3).ok()?.reply().ok()?;
        connection
            .randr_select_input(
                root,
                NotifyMask::SCREEN_CHANGE | NotifyMask::CRTC_CHANGE | NotifyMask::OUTPUT_CHANGE,
            )
            .ok()?
            .check()
            .ok()?;
        Some(Self { connection, root })
    }

    fn outputs(&self) -> Option<Vec<Output>> {
        let conn = &self.connection;
        let resources = conn
            .randr_get_screen_resources_current(self.root)
            .ok()?
            .reply()
            .ok()?;
        let mut outputs = Vec::new();
        for crtc in resources.crtcs {
            let info = conn
                .randr_get_crtc_info(crtc, resources.config_timestamp)
                .ok()?
                .reply()
                .ok()?;
            if info.status != SetConfig::SUCCESS {
                return None;
            }
            if info.mode == 0 {
                continue;
            }
            let transform = conn.randr_get_crtc_transform(crtc).ok()?.reply().ok()?;
            let order = if let [id] = info.outputs.as_slice() {
                let output = conn
                    .randr_get_output_info(*id, resources.config_timestamp)
                    .ok()?
                    .reply()
                    .ok()?;
                if output.status != SetConfig::SUCCESS {
                    return None;
                }
                match output.subpixel_order {
                    SubPixel::HORIZONTAL_RGB => Some(Mask::Rgb),
                    SubPixel::HORIZONTAL_BGR => Some(Mask::Bgr),
                    SubPixel::UNKNOWN => None,
                    _ => Some(Mask::Gray),
                }
            } else {
                Some(Mask::Gray)
            };
            outputs.push(Output {
                bounds: Rect::from_min_size(
                    pos2(info.x.into(), info.y.into()),
                    vec2(info.width.into(), info.height.into()),
                ),
                direct: info.rotation == Rotation::ROTATE0
                    && identity(transform.current_transform)
                    && transform.current_filter_name.is_empty(),
                order,
            });
        }
        Some(outputs)
    }
}

pub(super) struct Display {
    screen: Option<Screen>,
    outputs: Vec<Output>,
    preferences: Preferences,
    requested: Option<Mask>,
}

impl Display {
    pub(super) fn new(requested: Option<Mask>) -> Self {
        let mut preferences = Preferences::system();
        let screen = Screen::open();
        if let Some(screen) = &screen
            && let Ok(Some(db)) = new_from_resource_manager(&screen.connection)
        {
            preferences.xft(&db);
        }
        let outputs = screen
            .as_ref()
            .and_then(Screen::outputs)
            .unwrap_or_default();
        Self {
            screen,
            outputs,
            preferences,
            requested,
        }
    }

    pub(super) fn settings(&mut self, ctx: &egui::Context, opacity: f32) -> Settings {
        if let Some(screen) = &self.screen {
            match screen.connection.poll_for_event() {
                Ok(None) => {}
                Ok(Some(_)) => self.outputs = screen.outputs().unwrap_or_default(),
                Err(_) => {
                    self.outputs.clear();
                    self.screen = None;
                }
            }
        }
        let scale = ctx.pixels_per_point();
        let window = ctx.input(|i| i.viewport().inner_rect.map(|r| (r * scale).round()));
        Settings {
            hint: self.preferences.hint,
            mask: self.mask(window, scale, opacity),
        }
    }

    fn mask(&self, window: Option<Rect>, scale: f32, opacity: f32) -> Mask {
        let Some(window) = window.filter(Rect::is_positive) else {
            return Mask::Gray;
        };
        if opacity != 1.0 || scale < 1. || scale.fract() != 0. {
            return Mask::Gray;
        }
        let mut hits = self
            .outputs
            .iter()
            .filter(|o| o.bounds.intersect(window).is_positive());
        let Some(output) = hits.next() else {
            return Mask::Gray;
        };
        if hits.next().is_some()
            || !output.direct
            || !output.bounds.contains_rect(window)
            || output.order == Some(Mask::Gray)
        {
            return Mask::Gray;
        }
        let wanted = self.requested.or(self.preferences.order).or(output.order);
        if output.order.is_some() && wanted != output.order {
            return Mask::Gray;
        }
        wanted.unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_preferences_override_fontconfig_and_disable_unsupported_orders() {
        let mut p = Preferences::default();
        for (name, hint) in [
            ("hintnone", Hint::None),
            ("hintslight", Hint::Light),
            ("hintmedium", Hint::Medium),
            ("hintfull", Hint::Full),
        ] {
            p.xft(&Database::new_from_data(
                format!("Xft.hintstyle: {name}\nXft.rgba: bgr\n").as_bytes(),
            ));
            assert_eq!(p.hint, hint);
            assert_eq!(p.order, Some(Mask::Bgr));
        }
        p.xft(&Database::new_from_data(
            b"Xft.hinting: 0\nXft.hintstyle: hintfull\nXft.rgba: vrgb\n",
        ));
        assert_eq!(p.hint, Hint::None);
        assert_eq!(p.order, Some(Mask::Gray));
        p.xft(&Database::new_from_data(
            b"Xft.antialias: 0\nXft.rgba: rgb\n",
        ));
        assert_eq!(p.order, Some(Mask::Gray));
    }

    #[test]
    fn moving_between_outputs_requires_known_unscaled_geometry() {
        let rect = |x| Rect::from_min_size(pos2(x, 0.), vec2(100., 100.));
        let mut display = Display {
            screen: None,
            outputs: vec![
                Output {
                    bounds: rect(0.),
                    order: Some(Mask::Rgb),
                    direct: true,
                },
                Output {
                    bounds: rect(100.),
                    order: Some(Mask::Bgr),
                    direct: true,
                },
            ],
            requested: None,
            preferences: Preferences::default(),
        };
        for (x, expected) in [
            (0., Mask::Rgb),
            (50., Mask::Gray),
            (100., Mask::Bgr),
            (200., Mask::Gray),
        ] {
            for scale in [1., 1.25, 1.5, 2.] {
                assert_eq!(
                    display.mask(Some(rect(x)), scale, 1.),
                    if scale == 1. || scale == 2. {
                        expected
                    } else {
                        Mask::Gray
                    }
                );
                assert_eq!(display.mask(Some(rect(x)), scale, 0.88), Mask::Gray);
            }
        }
        assert_eq!(display.mask(None, 1., 1.), Mask::Gray);
        display.outputs[0].order = None;
        assert_eq!(display.mask(Some(rect(0.)), 1., 1.), Mask::Gray);
        display.preferences.order = Some(Mask::Rgb);
        assert_eq!(display.mask(Some(rect(0.)), 1., 1.), Mask::Rgb);
        assert_eq!(display.mask(Some(rect(100.)), 1., 1.), Mask::Gray);
        display.outputs[0].direct = false;
        display.requested = Some(Mask::Rgb);
        assert_eq!(display.mask(Some(rect(0.)), 1., 1.), Mask::Gray);
        let mut t = Transform {
            matrix11: 65536,
            matrix22: 65536,
            matrix33: 65536,
            ..Default::default()
        };
        assert!(identity(t));
        t.matrix22 = 81920;
        assert!(!identity(t));
    }
}
