//! A window owns the primary gesture from grip press through release, even
//! when the operation is cancelled before the button comes up.

use eframe::egui::{
    self, Align2, CursorIcon, Event, FontId, Key, PointerButton, Pos2, Rect, Sense, Stroke,
    StrokeKind, Ui, vec2,
};

use super::{Chrome, Pane, PaneView, Session, split_rects, terminal};
use crate::{action::Direction, gui::layout::Placement};

#[derive(Default)]
pub(in crate::gui) struct PaneDrag {
    captured: bool,
    gesture: Option<Gesture>,
}

struct Gesture {
    tab: usize,
    original: Pane,
    source: Session,
    origin: Pos2,
    moving: bool,
    preview: Option<Preview>,
}

struct Preview {
    target: Session,
    placement: Placement,
    root: Pane,
    bounds: Rect,
}

fn placement(rect: Rect, pos: Pos2) -> Placement {
    let left = pos.x - rect.left();
    let right = rect.right() - pos.x;
    let top = pos.y - rect.top();
    let bottom = rect.bottom() - pos.y;
    let x = left.min(right) / rect.width();
    let y = top.min(bottom) / rect.height();
    if x.min(y) > 0.25 {
        Placement::Swap
    } else if x <= y {
        Placement::Edge(if left < right {
            Direction::Left
        } else {
            Direction::Right
        })
    } else {
        Placement::Edge(if top < bottom {
            Direction::Up
        } else {
            Direction::Down
        })
    }
}

impl Preview {
    fn label(&self) -> &'static str {
        match self.placement {
            Placement::Swap => "Swap",
            Placement::Edge(Direction::Left) => "Move left",
            Placement::Edge(Direction::Right) => "Move right",
            Placement::Edge(Direction::Up) => "Move above",
            Placement::Edge(Direction::Down) => "Move below",
        }
    }
}

impl Gesture {
    fn paint(&self, ui: &Ui, region: Rect, chrome: Chrome) {
        let painter = ui.painter();
        if let Some(source) = bounds(&self.original, region, &self.source) {
            painter.rect_stroke(
                source,
                0,
                Stroke::new(2., chrome.accent),
                StrokeKind::Inside,
            );
        }
        if let Some(preview) = &self.preview {
            let rect = preview.bounds;
            painter.rect_filled(rect, 0, chrome.accent.gamma_multiply(0.20));
            painter.rect_stroke(rect, 0, Stroke::new(2., chrome.accent), StrokeKind::Inside);
            let painter = painter.with_clip_rect(rect);
            let label = painter.layout_no_wrap(
                preview.label().into(),
                FontId::proportional(13.),
                chrome.text,
            );
            painter.rect_filled(
                Rect::from_center_size(rect.center(), label.size() + vec2(20., 10.)),
                6,
                chrome.surface_raised,
            );
            painter.galley(
                Align2::CENTER_CENTER
                    .anchor_size(rect.center(), label.size())
                    .min,
                label,
                chrome.text,
            );
        }
    }

    fn preview_at(
        &mut self,
        ui: &Ui,
        region: Rect,
        pos: Pos2,
        view: &PaneView<'_>,
    ) -> Option<Preview> {
        let (target, rect) = hit(ui, &self.original, region, pos)?;
        if target == &self.source || !view.terminals.contains_key(target) {
            return None;
        }
        let placement = placement(rect, pos);
        let (target, root) = match self.preview.take() {
            Some(p) if p.target == *target && p.placement == placement => (p.target, p.root),
            _ => (
                target.clone(),
                self.original
                    .drop_candidate(&self.source, target, placement)?,
            ),
        };
        // Recheck actual cell geometry even on a cache hit. The window,
        // font or display scale may have changed since the previous frame.
        let moved = bounds(&root, region, &self.source)?;
        if matches!(placement, Placement::Edge(_)) {
            let other = bounds(&root, region, &target)?;
            for rect in [moved, other] {
                if !terminal::fits_cell(
                    ui.painter(),
                    rect,
                    view.config,
                    #[cfg(target_os = "linux")]
                    view.batch.as_ref(),
                ) {
                    return None;
                }
            }
        }
        Some(Preview {
            target,
            placement,
            root,
            bounds: moved,
        })
    }
}

// Hit-test original leaves and locate moved leaves using exactly the same
// rounded divisions as the painter. Divider handles exclude both neighbours.
#[derive(Clone, Copy)]
enum Lookup<'a> {
    Session(&'a Session),
    Pointer(Pos2),
}

fn leaf<'a>(pane: &'a Pane, region: Rect, lookup: Lookup<'_>) -> Option<(&'a Session, Rect)> {
    if !region.is_positive() || matches!(lookup, Lookup::Pointer(p) if !region.contains(p)) {
        return None;
    }
    match pane {
        Pane::Terminal(s) if matches!(lookup, Lookup::Session(wanted) if s != wanted) => None,
        Pane::Terminal(s) => Some((s, region)),
        Pane::Split {
            axis,
            share,
            first,
            second,
        } => {
            let rects = split_rects(region, *axis, *share);
            if matches!(lookup, Lookup::Pointer(p) if rects.hit_rect.contains(p)) {
                return None;
            }
            leaf(first, rects.front, lookup).or_else(|| leaf(second, rects.back, lookup))
        }
    }
}

fn bounds(pane: &Pane, region: Rect, session: &Session) -> Option<Rect> {
    leaf(pane, region, Lookup::Session(session)).map(|(_, rect)| rect)
}

fn hit<'a>(ui: &Ui, pane: &'a Pane, region: Rect, pos: Pos2) -> Option<(&'a Session, Rect)> {
    if ui.ctx().layer_id_at(pos) != Some(ui.layer_id()) {
        return None;
    }
    leaf(pane, region, Lookup::Pointer(pos))
}

impl PaneDrag {
    pub(in crate::gui) fn captured(&self) -> bool {
        self.captured
    }

    pub(in crate::gui) fn consume_escape(&mut self, ctx: &egui::Context) {
        if self.captured {
            ctx.input_mut(|input| {
                input.events.retain(|event| {
                    if matches!(
                        event,
                        Event::Key {
                            key: Key::Escape,
                            pressed: true,
                            ..
                        }
                    ) {
                        self.cancel();
                        return false;
                    }
                    true
                });
            });
        }
    }

    pub(in crate::gui) fn cancel(&mut self) {
        // Keep capture until finish sees the release, even after cancellation.
        self.gesture = None;
    }

    pub(in crate::gui) fn hide(&mut self, ctx: &egui::Context) {
        self.cancel();
        self.captured &= ctx.input(|i| i.pointer.primary_down());
    }

    pub(super) fn update(
        &mut self,
        ui: &Ui,
        enabled: bool,
        tab: usize,
        pane: &Pane,
        region: Rect,
        view: &PaneView<'_>,
    ) -> bool {
        let focused = ui.input(|i| i.focused && !i.events.contains(&Event::WindowFocused(false)));
        let press = ui.input(|i| {
            i.events.iter().find_map(|event| match event {
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers,
                } => Some((*pos, modifiers.shift)),
                _ => None,
            })
        });
        if let Some((pos, shift)) = press {
            // A new press also ends stale capture if the backend missed a
            // release while the window was unfocused.
            *self = Self::default();
            if enabled
                && focused
                && !shift
                && let Some((source, rect)) = hit(ui, pane, region, pos)
                && let Some(terminal) = view.terminals.get(source)
                && terminal
                    .grip_rect(ui.painter(), rect)
                    .is_some_and(|grip| grip.contains(pos))
            {
                self.captured = true;
                self.gesture = Some(Gesture {
                    tab,
                    original: pane.clone(),
                    source: source.clone(),
                    origin: pos,
                    moving: false,
                    preview: None,
                });
                self.consume_escape(ui.ctx());
            }
        }
        if !enabled
            || !focused
            || self.gesture.as_ref().is_some_and(|g| {
                g.tab != tab
                    || g.original != *pane
                    || !view.terminals.contains_key(&g.source)
                    || g.preview
                        .as_ref()
                        .is_some_and(|p| !view.terminals.contains_key(&p.target))
            })
        {
            self.gesture = None;
        }
        if let Some(g) = &mut self.gesture {
            let pointer = ui.input(|i| {
                i.events
                    .iter()
                    .find_map(|event| match event {
                        Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed: false,
                            ..
                        } => Some(*pos),
                        _ => None,
                    })
                    .or_else(|| i.pointer.hover_pos())
            });
            g.moving |= pointer.is_some_and(|p| p.distance(g.origin) >= 4.);
            if g.moving {
                g.preview = pointer.and_then(|pos| g.preview_at(ui, region, pos, view));
            }
        }
        self.captured
    }

    pub(super) fn finish(
        &mut self,
        ui: &mut Ui,
        pane: &mut Pane,
        region: Rect,
        view: &PaneView<'_>,
        enabled: bool,
    ) -> Option<Session> {
        if self.captured && !ui.input(|i| i.pointer.primary_down()) {
            self.captured = false;
            ui.ctx().request_repaint();
            let gesture = self.gesture.take()?;
            if ui.input(|i| i.pointer.primary_released())
                && let Some(preview) = gesture.preview
            {
                *pane = preview.root;
                return Some(gesture.source);
            }
            return None;
        }
        if let Some(g) = &self.gesture {
            ui.ctx().set_cursor_icon(if g.moving {
                CursorIcon::Grabbing
            } else {
                CursorIcon::Grab
            });
            if g.moving {
                g.paint(ui, region, view.chrome);
            }
        } else if enabled
            && !self.captured
            && !egui::Popup::is_any_open(ui.ctx())
            && let Some(pos) = ui.input(|i| {
                (!i.modifiers.shift && !i.pointer.any_down())
                    .then(|| i.pointer.hover_pos())
                    .flatten()
            })
            && let Some((session, rect)) = hit(ui, pane, region, pos)
            && let Some(terminal) = view.terminals.get(session)
            && let Some(grip) = terminal.grip_rect(ui.painter(), rect)
        {
            paint_grip(ui, session, grip, grip.contains(pos), view.chrome);
        }
        None
    }
}

fn paint_grip(ui: &mut Ui, session: &Session, grip: Rect, hovered: bool, chrome: Chrome) {
    let painter = ui.painter();
    painter.rect_filled(
        grip,
        5,
        if hovered {
            chrome.surface_hover
        } else {
            chrome.surface_raised.gamma_multiply(0.88)
        },
    );
    for x in [-2.5, 2.5] {
        for y in [-5., 0., 5.] {
            painter.circle_filled(
                grip.center() + vec2(x, y),
                1.5,
                if hovered {
                    chrome.text
                } else {
                    chrome.text_muted
                },
            );
        }
    }
    ui.interact(
        grip,
        ui.scope_id().with(("pane-grip", session)),
        Sense::hover(),
    )
    .on_hover_text("Drag to move pane");
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn corners_compare_proportions_and_prefer_horizontal_on_ties() {
        let rect = Rect::from_min_size(pos2(10., 20.), vec2(400., 100.));
        for (x, y, direction) in [
            (40., 10., Direction::Left),
            (360., 90., Direction::Right),
            (50., 10., Direction::Up),
            (320., 90., Direction::Down),
            (100., 50., Direction::Left),
            (200., 75., Direction::Down),
        ] {
            assert_eq!(
                placement(rect, rect.min + vec2(x, y)),
                Placement::Edge(direction)
            );
        }
        assert_eq!(placement(rect, rect.min + vec2(101., 26.)), Placement::Swap);
    }
}
