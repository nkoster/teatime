//! Draw the split tree, route pane interactions and handle divider drags.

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
    pub(super) renderer: Option<&'a mut freetype::Renderer>,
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
    pub(super) fn show(&mut self, ui: &mut Ui, pane: &mut Pane, region: Rect) {
        match pane {
            Pane::Terminal(session) => {
                if let Some(terminal) = self.terminals.get_mut(session) {
                    let is_active = self.active == Some(session);
                    let style = Presentation {
                        #[cfg(target_os = "linux")]
                        batch: self.renderer.as_mut().and_then(|renderer| {
                            let terminal = &self.config.terminal;
                            renderer.batch(
                                ui.ctx(),
                                terminal.font_size,
                                terminal.line_height,
                                self.opacity,
                            )
                        }),
                        config: self.config,
                        theme: self.theme,
                        chrome: self.chrome,
                        opacity: self.opacity,
                        active: is_active,
                        accept_input: self.accept_input,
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
                            .id_salt(session.name.as_str())
                            .max_rect(region)
                            .layout(Layout::top_down(Align::Min)),
                    );
                    child.set_clip_rect(region);
                    let report_right_click = self.config.terminal.mouse_reporting
                        && self.config.terminal.mouse_reporting_right_click
                        && terminal.mouse_tracking_active();
                    let shift = ui.input(|i| i.modifiers.shift);
                    let (response, link) = terminal.show(&mut child, region, &style);
                    if response.clicked()
                        || response.middle_clicked()
                        || response.secondary_clicked()
                        || response.drag_started()
                    {
                        self.focused = Some(session.clone());
                    }
                    if self.accept_input
                        && response.clicked()
                        && ui.input(|i| i.modifiers.ctrl || i.modifiers.mac_cmd)
                        && let Some(uri) = link.as_ref().filter(|uri| terminal::is_web_link(uri))
                    {
                        self.open_link = Some(uri.clone());
                    }
                    if self.accept_input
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
                // Crisp 1px hairline visual divider with a comfortable 6px drag hit target.
                const VISUAL_GAP: f32 = 1.0;
                const HIT_WIDTH: f32 = 6.0;
                let (mut front, mut back) = (region, region);
                let (divider_rect, hit_rect) = match axis {
                    Axis::Horizontal => {
                        let boundary = (region.left() + region.width() * *share).round();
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
                        let boundary = (region.top() + region.height() * *share).round();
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
                if front.is_positive() {
                    self.show(ui, first, front);
                }
                if back.is_positive() {
                    self.show(ui, second, back);
                }
                let response = ui
                    .interact(
                        hit_rect,
                        ui.scope_id().with((
                            "split",
                            first.first().name.as_str(),
                            second.first().name.as_str(),
                        )),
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
                if response.dragged() {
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
