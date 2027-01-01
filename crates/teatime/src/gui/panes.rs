//! Draw the split tree, route pane interactions and handle divider drags.

mod drag;
pub(super) use drag::PaneDrag;

use std::collections::BTreeMap;

use eframe::egui::{self, Align, Layout, Rect, Sense, Stroke, StrokeKind, Ui, pos2};

#[cfg(target_os = "linux")]
use super::freetype;
use super::{
    layout::{Axis, Pane, Session},
    shortcuts::hint_for,
    terminal::{self, Attachment, Presentation, SearchMatch, Terminal},
    theme::{Chrome, menu_divider, menu_item, menu_item_destructive},
};
use crate::{
    action::{Action, SplitDirection},
    config::Config,
};

pub(super) struct PaneView<'a> {
    #[cfg(target_os = "linux")]
    pub(super) batch: Option<freetype::Batch>,
    pub(super) config: &'a Config,
    pub(super) theme: &'a crate::config::Theme,
    pub(super) opacity: f32,
    pub(super) active: Option<&'a Session>,
    pub(super) focused: Option<Session>,
    pub(super) context_action: Option<Action>,
    pub(super) open_link: Option<String>,
    pub(super) terminals: &'a mut BTreeMap<Session, Terminal>,
    pub(super) shortcut_hints: &'a BTreeMap<String, String>,
    pub(super) chrome: Chrome,
    pub(super) accept_input: bool,
    pub(super) find_open: bool,
    pub(super) pane_numbers: &'a BTreeMap<Session, usize>,
    pub(super) search: Option<(Attachment, &'a [SearchMatch], usize)>,
    pub(super) search_total_scrollback: Option<u32>,
    pub(super) zoomed: bool,
    pub(super) is_split: bool,
}

impl PaneView<'_> {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        pane: &mut Pane,
        region: Rect,
        drag: &mut PaneDrag,
        tab: usize,
    ) -> Option<Session> {
        let enabled = self.is_split
            && self.accept_input
            && !egui::Popup::is_any_open(ui.ctx())
            && !ui.ctx().any_popup_open()
            && !self
                .active
                .and_then(|s| self.terminals.get(s))
                .is_some_and(Terminal::confirming_paste);
        let captured = drag.update(ui, enabled, tab, pane, region, self);
        self.draw(ui, pane, region, captured);
        drag.finish(ui, pane, region, self, enabled)
    }

    fn draw(&mut self, ui: &mut Ui, pane: &mut Pane, region: Rect, captured: bool) {
        match pane {
            Pane::Terminal(session) => {
                if let Some(terminal) = self.terminals.get_mut(session) {
                    let is_active = self.active == Some(session);
                    let style = Presentation {
                        #[cfg(target_os = "linux")]
                        batch: self.batch.clone(),
                        config: self.config,
                        theme: self.theme,
                        chrome: self.chrome,
                        opacity: self.opacity,
                        active: is_active,
                        accept_input: self.accept_input,
                        pane_drag: captured,
                        is_split: self.is_split,
                        find_open: self.find_open && is_active,
                        pane_number: self.pane_numbers.get(session).copied(),
                        search: if is_active { self.search } else { None },
                        search_total_scrollback: if is_active {
                            self.search_total_scrollback
                        } else {
                            None
                        },
                    };
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .scope_id(ui.scope_id().with(("terminal", &*session)))
                            .max_rect(region)
                            .layout(Layout::top_down(Align::Min)),
                    );
                    child.set_clip_rect(region);
                    let report_right_click = self.config.terminal.mouse_reporting
                        && self.config.terminal.mouse_reporting_right_click
                        && terminal.mouse_tracking_active();
                    let shift = ui.input(|i| i.modifiers.shift);
                    let (response, link) = terminal.show(&mut child, region, &style);
                    if !captured
                        && (response.clicked()
                            || response.middle_clicked()
                            || response.secondary_clicked()
                            || response.drag_started())
                    {
                        self.focused = Some(session.clone());
                    }
                    if !captured
                        && self.accept_input
                        && response.clicked()
                        && ui.input(|i| i.modifiers.ctrl || i.modifiers.mac_cmd)
                        && let Some(uri) = link.as_ref().filter(|uri| terminal::is_web_link(uri))
                    {
                        self.open_link = Some(uri.clone());
                    }
                    if !captured
                        && self.accept_input
                        && (!report_right_click || shift || response.context_menu_opened())
                    {
                        let link_id = response.id.with("context-link");
                        if response.secondary_clicked() {
                            ui.ctx().data_mut(|data| data.insert_temp(link_id, link));
                        }
                        let chrome = self.chrome;
                        let hints = self.shortcut_hints;
                        let zoomed = self.zoomed;
                        let remotes = &self.config.remote_hosts;
                        response.context_menu(|ui| {
                            ui.set_min_width(224.0);
                            if let Some(uri) = ui
                                .ctx()
                                .data(|data| data.get_temp::<Option<String>>(link_id))
                                .flatten()
                            {
                                if terminal::is_web_link(&uri)
                                    && menu_item(ui, chrome, "Open link", None)
                                {
                                    self.open_link = Some(uri.clone());
                                    ui.close();
                                }
                                if menu_item(ui, chrome, "Copy link address", None) {
                                    ui.ctx().copy_text(uri);
                                    ui.close();
                                }
                                menu_divider(ui, chrome);
                            }
                            if menu_item(
                                ui,
                                chrome,
                                "Copy",
                                hint_for(hints, &Action::ClipboardCopy),
                            ) {
                                self.context_action = Some(Action::ClipboardCopy);
                                ui.close();
                            }
                            if menu_item(
                                ui,
                                chrome,
                                "Paste",
                                hint_for(hints, &Action::ClipboardPaste),
                            ) {
                                self.context_action = Some(Action::ClipboardPaste);
                                ui.close();
                            }
                            if menu_item(ui, chrome, "Find…", hint_for(hints, &Action::FindOpen))
                            {
                                self.context_action = Some(Action::FindOpen);
                                ui.close();
                            }
                            menu_divider(ui, chrome);
                            let split_right = Action::PaneSplit {
                                direction: SplitDirection::Right,
                                host: None,
                            };
                            if menu_item(ui, chrome, "Split right", hint_for(hints, &split_right)) {
                                self.context_action = Some(split_right);
                                ui.close();
                            }
                            let split_down = Action::PaneSplit {
                                direction: SplitDirection::Down,
                                host: None,
                            };
                            if menu_item(ui, chrome, "Split down", hint_for(hints, &split_down)) {
                                self.context_action = Some(split_down);
                                ui.close();
                            }
                            let split_auto = Action::PaneSplit {
                                direction: SplitDirection::Auto,
                                host: None,
                            };
                            if menu_item(ui, chrome, "Split auto", hint_for(hints, &split_auto)) {
                                self.context_action = Some(split_auto);
                                ui.close();
                            }
                            if !remotes.is_empty() {
                                ui.menu_button("Split with remote", |ui| {
                                    for remote in remotes {
                                        if menu_item(ui, chrome, &remote.label, None) {
                                            self.context_action = Some(Action::PaneSplit {
                                                direction: SplitDirection::Right,
                                                host: Some(remote.host.clone()),
                                            });
                                            ui.close();
                                        }
                                    }
                                });
                            }
                            menu_divider(ui, chrome);
                            let zoom_label = if zoomed { "Unzoom pane" } else { "Zoom pane" };
                            if menu_item(ui, chrome, zoom_label, hint_for(hints, &Action::PaneZoom))
                            {
                                self.context_action = Some(Action::PaneZoom);
                                ui.close();
                            }
                            if menu_item(
                                ui,
                                chrome,
                                "Balance panes",
                                hint_for(hints, &Action::PaneBalance),
                            ) {
                                self.context_action = Some(Action::PaneBalance);
                                ui.close();
                            }
                            if menu_item(
                                ui,
                                chrome,
                                "Move to new tab",
                                hint_for(hints, &Action::PaneMoveToNewTab),
                            ) {
                                self.context_action = Some(Action::PaneMoveToNewTab);
                                ui.close();
                            }
                            menu_divider(ui, chrome);
                            if menu_item(
                                ui,
                                chrome,
                                "History",
                                hint_for(hints, &Action::PaneHistory),
                            ) {
                                self.context_action = Some(Action::PaneHistory);
                                ui.close();
                            }
                            if menu_item(
                                ui,
                                chrome,
                                "Reconnect",
                                hint_for(hints, &Action::PaneReconnect),
                            ) {
                                self.context_action = Some(Action::PaneReconnect);
                                ui.close();
                            }
                            let rename_cmd = Action::SessionRename { name: None };
                            if menu_item(
                                ui,
                                chrome,
                                "Rename session…",
                                hint_for(hints, &rename_cmd),
                            ) {
                                self.context_action = Some(rename_cmd);
                                ui.close();
                            }
                            let detach_cmd = Action::PaneClose { kill: false };
                            if menu_item(ui, chrome, "Detach pane", hint_for(hints, &detach_cmd)) {
                                self.context_action = Some(detach_cmd);
                                ui.close();
                            }
                            menu_divider(ui, chrome);
                            let end_cmd = Action::PaneClose { kill: true };
                            if menu_item_destructive(
                                ui,
                                chrome,
                                "End session…",
                                hint_for(hints, &end_cmd),
                            ) {
                                self.context_action = Some(end_cmd);
                                ui.close();
                            }
                        });
                        if !response.context_menu_opened() {
                            ui.ctx().data_mut(|data| {
                                data.remove::<Option<String>>(link_id);
                            });
                        }
                    }
                    // Subtle active-pane focus indicator only when multiple panes are visible.
                    if self.is_split && is_active {
                        ui.painter().hline(
                            region.x_range(),
                            region.top() + 1.0,
                            Stroke::new(2.0, self.chrome.accent),
                        );
                        ui.painter().rect_stroke(
                            region,
                            0,
                            Stroke::new(1.0, self.chrome.accent.gamma_multiply(0.35)),
                            StrokeKind::Inside,
                        );
                    }
                }
            }
            Pane::Split {
                axis,
                share,
                first,
                second,
            } => {
                let SplitRects {
                    front,
                    back,
                    divider_rect,
                    hit_rect,
                } = split_rects(region, *axis, *share);
                if front.is_positive() {
                    self.draw(ui, first, front, captured);
                }
                if back.is_positive() {
                    self.draw(ui, second, back, captured);
                }
                let response = ui
                    .interact(
                        hit_rect,
                        ui.scope_id().with(("split", first.first(), second.first())),
                        Sense::drag(),
                    )
                    .on_hover_cursor(match axis {
                        Axis::Horizontal => egui::CursorIcon::ResizeHorizontal,
                        Axis::Vertical => egui::CursorIcon::ResizeVertical,
                    });
                let divider_color = if response.dragged() || response.hovered() {
                    self.chrome.accent
                } else {
                    self.chrome.edge
                };
                ui.painter().rect_filled(divider_rect, 0, divider_color);
                if !captured && response.dragged() {
                    let delta = ui.input(|input| input.pointer.delta());
                    let proportion = match axis {
                        Axis::Horizontal => delta.x / region.width().max(1.0),
                        Axis::Vertical => delta.y / region.height().max(1.0),
                    };
                    *share = (*share + proportion).clamp(0.15, 0.85);
                }
            }
        }
    }
}

struct SplitRects {
    front: Rect,
    back: Rect,
    divider_rect: Rect,
    hit_rect: Rect,
}

fn split_rects(region: Rect, axis: Axis, share: f32) -> SplitRects {
    // Crisp 1px hairline visual divider with a comfortable 6px drag hit target.
    const VISUAL_GAP: f32 = 1.0;
    const HIT_WIDTH: f32 = 6.0;
    let (mut front, mut back) = (region, region);
    let (divider_rect, hit_rect) = match axis {
        Axis::Horizontal => {
            let boundary = (region.left() + region.width() * share).round();
            front.max.x = boundary;
            back.min.x = boundary + VISUAL_GAP;
            (
                Rect::from_min_max(
                    pos2(boundary, region.top()),
                    pos2(boundary + VISUAL_GAP, region.bottom()),
                ),
                Rect::from_min_max(
                    pos2(boundary - HIT_WIDTH * 0.5, region.top()),
                    pos2(boundary + HIT_WIDTH * 0.5, region.bottom()),
                ),
            )
        }
        Axis::Vertical => {
            let boundary = (region.top() + region.height() * share).round();
            front.max.y = boundary;
            back.min.y = boundary + VISUAL_GAP;
            (
                Rect::from_min_max(
                    pos2(region.left(), boundary),
                    pos2(region.right(), boundary + VISUAL_GAP),
                ),
                Rect::from_min_max(
                    pos2(region.left(), boundary - HIT_WIDTH * 0.5),
                    pos2(region.right(), boundary + HIT_WIDTH * 0.5),
                ),
            )
        }
    };
    SplitRects {
        front,
        back,
        divider_rect,
        hit_rect,
    }
}
