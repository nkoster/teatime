//! Toolbar, tab strip, and the menu shown when the tab strip is hidden.

use std::collections::BTreeMap;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, Order, Rect,
    RichText, Sense, Stroke, StrokeKind, Ui, ViewportCommand, pos2, vec2,
};

use super::{
    layout::{self, Session, Window},
    shortcuts::hint_for,
    terminal::{Status, Terminal, with_opacity},
    theme::{
        CHROME_HEIGHT, Chrome, RADIUS_SM, UI_TEXT_SIZE, VERTICAL_CHROME_WIDTH,
        draw_hairline_bottom, draw_hairline_left, draw_hairline_right, draw_hairline_top,
        menu_divider, menu_item, menu_item_destructive,
    },
};
use crate::{
    action::{Action, SplitDirection},
    config::{Config, Toolbar},
};

pub(super) fn should_show_chrome(window: &Window, config: &Config) -> bool {
    if !config.appearance.auto_hide_tab_bar {
        return true;
    }
    window.tabs.len() > 1 || window.sidebar_visible
}

pub(super) enum ChromeIntent {
    Action(Action),
    CloseTab(usize),
}

fn sessions_menu_body(ui: &mut Ui, config: &Config, chrome: Chrome, action: &mut Option<Action>) {
    if menu_item(ui, chrome, "Attach local session…", None) {
        *action = Some(Action::SessionsPick { host: None });
        ui.close();
    }
    if !config.remote_hosts.is_empty() {
        menu_divider(ui, chrome);
        for host in &config.remote_hosts {
            ui.menu_button(&host.label, |ui| {
                if menu_item(ui, chrome, "New remote shell", None) {
                    *action = Some(Action::TabNew {
                        host: Some(host.host.clone()),
                    });
                    ui.close();
                }
                if menu_item(ui, chrome, "Split right (remote)", None) {
                    *action = Some(Action::PaneSplit {
                        direction: SplitDirection::Right,
                        host: Some(host.host.clone()),
                    });
                    ui.close();
                }
                if menu_item(ui, chrome, "Attach remote session…", None) {
                    *action = Some(Action::SessionsPick {
                        host: Some(host.host.clone()),
                    });
                    ui.close();
                }
            });
        }
    }
}

fn view_menu_body(
    ui: &mut Ui,
    hints: &BTreeMap<String, String>,
    chrome: Chrome,
    action: &mut Option<Action>,
) {
    let groups: &[&[(&str, Action)]] = &[
        &[
            ("New window", Action::WindowNew),
            ("Fullscreen", Action::WindowFullscreen),
        ],
        &[
            (
                "Split right",
                Action::PaneSplit {
                    direction: SplitDirection::Right,
                    host: None,
                },
            ),
            (
                "Split down",
                Action::PaneSplit {
                    direction: SplitDirection::Down,
                    host: None,
                },
            ),
            (
                "Split auto",
                Action::PaneSplit {
                    direction: SplitDirection::Auto,
                    host: None,
                },
            ),
            ("Balance panes", Action::PaneBalance),
            ("Zoom pane", Action::PaneZoom),
            ("Go to pane…", Action::PaneGoTo { index: None }),
            ("Move pane to new tab", Action::PaneMoveToNewTab),
        ],
        &[
            ("Find…", Action::FindOpen),
            ("History", Action::PaneHistory),
            ("Reconnect", Action::PaneReconnect),
        ],
        &[
            ("Rename tab…", Action::TabRename { title: None }),
            ("Close tab", Action::TabClose),
            ("Detach pane", Action::PaneClose { kill: false }),
        ],
        &[("Reload config", Action::ConfigReload)],
    ];
    for (idx, group) in groups.iter().enumerate() {
        if idx > 0 {
            menu_divider(ui, chrome);
        }
        for (label, command) in *group {
            if menu_item(ui, chrome, label, hint_for(hints, command)) {
                *action = Some(command.clone());
                ui.close();
            }
        }
    }
    menu_divider(ui, chrome);
    let end_cmd = Action::PaneClose { kill: true };
    if menu_item_destructive(ui, chrome, "End session…", hint_for(hints, &end_cmd)) {
        *action = Some(end_cmd);
        ui.close();
    }
    if menu_item(
        ui,
        chrome,
        "Close window",
        hint_for(hints, &Action::WindowClose),
    ) {
        *action = Some(Action::WindowClose);
        ui.close();
    }
}

fn tab_row_title(
    tab: &layout::Tab,
    index: usize,
    terminals: &BTreeMap<Session, Terminal>,
) -> String {
    if tab.title.is_none()
        && let Some(osc) = terminals.get(tab.root.first()).and_then(Terminal::title)
    {
        let prefix = if tab.zoomed.is_some() { "[Z] " } else { "" };
        return format!("{prefix}{osc}");
    }
    tab.display_title(index)
}

fn tab_status_color(
    tab: &layout::Tab,
    terminals: &BTreeMap<Session, Terminal>,
    chrome: Chrome,
) -> Option<Color32> {
    match terminals.get(tab.root.first()).map(Terminal::status) {
        Some(Status::Attached) => None,
        Some(Status::Connecting | Status::Reconnecting) => Some(chrome.status_warn),
        Some(Status::Exited(_)) => Some(chrome.text_faint),
        Some(Status::Failed { .. }) => Some(chrome.status_danger),
        None => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_tab_item(
    ui: &mut Ui,
    index: usize,
    tab: &layout::Tab,
    is_active: bool,
    vertical: bool,
    terminals: &BTreeMap<Session, Terminal>,
    hints: &BTreeMap<String, String>,
    chrome: Chrome,
    intent: &mut Option<ChromeIntent>,
) {
    let title = tab_row_title(tab, index, terminals);
    let dot_color = tab_status_color(tab, terminals, chrome);
    let text_color = if is_active {
        chrome.text
    } else {
        chrome.text_muted
    };
    let galley = ui
        .painter()
        .layout_no_wrap(title, FontId::proportional(UI_TEXT_SIZE), text_color);
    let dot_space = if dot_color.is_some() { 13.0 } else { 0.0 };
    let desired = if vertical {
        vec2(ui.available_width().max(110.0), 28.0)
    } else {
        let w = (galley.size().x + dot_space + 38.0).clamp(76.0, 210.0);
        vec2(w, CHROME_HEIGHT - 8.0)
    };
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    let hovered = response.hovered() || ui.rect_contains_pointer(rect);

    // Elevated neutral pill for the active tab so `chrome.accent` stays reserved
    // for the focused split pane border instead of stacking two blue lines.
    if is_active {
        ui.painter().rect(
            rect,
            CornerRadius::same(RADIUS_SM),
            chrome.surface_raised,
            Stroke::new(1.0, chrome.edge_strong),
            StrokeKind::Inside,
        );
    } else if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_SM), chrome.surface_hover);
    }

    let mut content_x = rect.left() + 9.0;
    if let Some(color) = dot_color {
        ui.painter()
            .circle_filled(pos2(content_x + 3.0, rect.center().y), 3.0, color);
        content_x += 12.0;
    }

    let close_rect =
        Rect::from_center_size(pos2(rect.right() - 12.0, rect.center().y), vec2(16.0, 16.0));
    let show_close = is_active || hovered;
    let text_right = if show_close {
        close_rect.left() - 4.0
    } else {
        rect.right() - 8.0
    };
    let text_clip = Rect::from_min_max(
        pos2(content_x, rect.top()),
        pos2(text_right.max(content_x), rect.bottom()),
    );
    ui.painter().with_clip_rect(text_clip).galley(
        pos2(content_x, rect.center().y - galley.size().y * 0.5),
        galley,
        text_color,
    );

    let mut closed_via_x = false;
    if show_close {
        let close_resp = ui.interact(
            close_rect,
            ui.scope_id().with(("tab-close", index)),
            Sense::click(),
        );
        if close_resp.hovered() {
            ui.painter().rect_filled(
                close_rect,
                CornerRadius::same(RADIUS_SM),
                chrome.surface_hover,
            );
        }
        ui.painter().text(
            close_rect.center(),
            Align2::CENTER_CENTER,
            "×",
            FontId::proportional(13.0),
            if close_resp.hovered() {
                chrome.text
            } else {
                chrome.text_faint
            },
        );
        if close_resp.on_hover_text("Close tab").clicked() {
            *intent = Some(ChromeIntent::CloseTab(index));
            closed_via_x = true;
        }
    }

    let response = response.on_hover_text(&tab.root.first().name);
    if !closed_via_x {
        if response.middle_clicked() {
            *intent = Some(ChromeIntent::CloseTab(index));
        } else if response.clicked() || response.secondary_clicked() {
            *intent = Some(ChromeIntent::Action(Action::TabGoto { index: index + 1 }));
        }
    }
    response.context_menu(|ui| {
        let rename_cmd = Action::TabRename { title: None };
        if menu_item(ui, chrome, "Rename tab…", hint_for(hints, &rename_cmd)) {
            *intent = Some(ChromeIntent::Action(rename_cmd));
            ui.close();
        }
        let new_cmd = Action::TabNew { host: None };
        if menu_item(ui, chrome, "New tab", hint_for(hints, &new_cmd)) {
            *intent = Some(ChromeIntent::Action(new_cmd));
            ui.close();
        }
        menu_divider(ui, chrome);
        if menu_item(ui, chrome, "Close tab", hint_for(hints, &Action::TabClose)) {
            *intent = Some(ChromeIntent::CloseTab(index));
            ui.close();
        }
    });
}

const SIDEBAR_ICON_SIZE: egui::Vec2 = vec2(16.0, 12.0);
const SIDEBAR_ICON_CORNER: u8 = 3;

fn toolbar_sidebar_button(
    ui: &mut Ui,
    chrome: Chrome,
    active: bool,
    draggable: bool,
    tip: &str,
) -> egui::Response {
    let sense = if draggable {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(30.0, ui.spacing().interact_size.y), sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), tip));

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let hovered = response.hovered();
        let bg_fill = if active || hovered {
            chrome.surface_hover
        } else {
            Color32::TRANSPARENT
        };
        let bg_stroke = if hovered {
            Stroke::new(1.0, chrome.edge_strong)
        } else if active {
            Stroke::new(1.0, chrome.edge)
        } else {
            Stroke::NONE
        };
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_SM),
            bg_fill,
            bg_stroke,
            StrokeKind::Inside,
        );

        let fg = if active || hovered {
            chrome.text
        } else {
            chrome.text_muted
        };
        let left = (rect.center().x - SIDEBAR_ICON_SIZE.x * 0.5).round();
        let top = (rect.center().y - SIDEBAR_ICON_SIZE.y * 0.5).round();
        let icon_rect = Rect::from_min_size(pos2(left, top), SIDEBAR_ICON_SIZE);
        let divider_x = icon_rect.left() + 5.5;

        if active {
            let pane_rect = Rect::from_min_max(
                pos2(icon_rect.left() + 0.5, icon_rect.top() + 0.5),
                pos2(divider_x, icon_rect.bottom() - 0.5),
            );
            painter.rect_filled(
                pane_rect,
                CornerRadius {
                    nw: SIDEBAR_ICON_CORNER - 1,
                    sw: SIDEBAR_ICON_CORNER - 1,
                    ne: 0,
                    se: 0,
                },
                fg,
            );
        }
        painter.vline(
            divider_x,
            (icon_rect.top() + 0.75)..=(icon_rect.bottom() - 0.75),
            Stroke::new(1.25, fg),
        );
        painter.rect_stroke(
            icon_rect,
            CornerRadius::same(SIDEBAR_ICON_CORNER),
            Stroke::new(1.35, fg),
            StrokeKind::Inside,
        );
    }

    response.on_hover_text(tip)
}

fn toolbar_icon_button(
    ui: &mut Ui,
    chrome: Chrome,
    icon: &str,
    active: bool,
    tip: &str,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(30.0, ui.spacing().interact_size.y), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), tip));

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_SM),
            if active {
                chrome.accent_subtle
            } else {
                Color32::TRANSPARENT
            },
            ui.style().interact(&response).bg_stroke,
            StrokeKind::Inside,
        );

        // Fit the visible glyph inside the border with room for antialiasing.
        let size = rect.shrink(3.0).size().min_elem();
        let color = if active {
            chrome.accent
        } else {
            chrome.text_muted
        };
        let galley = painter.layout_no_wrap(icon.into(), FontId::proportional(size * 1.5), color);
        let bounds = galley.mesh_bounds;
        let scale = size / bounds.size().max_elem();
        let mut shape = egui::epaint::TextShape::new(pos2(0.0, 0.0), galley, color);
        shape.transform(egui::emath::TSTransform::new(
            rect.center().to_vec2() - bounds.center().to_vec2() * scale,
            scale,
        ));
        painter.add(shape);
    }

    response.on_hover_text(tip)
}

/// Ultra-compact single-row chrome bar (tabs first, quiet edge-aligned icon triggers)
/// supporting Above, Below, Left, and Right placements cleanly.
#[allow(clippy::too_many_arguments)]
pub(super) fn chrome_bar(
    ui: &mut Ui,
    window: &Window,
    config: &Config,
    terminals: &BTreeMap<Session, Terminal>,
    hints: &BTreeMap<String, String>,
    chrome: Chrome,
    opacity: f32,
) -> Option<ChromeIntent> {
    let id = egui::Id::unique(("terminal-toolbar", window.id));
    let position = config.appearance.toolbar;
    let vertical = matches!(position, Toolbar::Left | Toolbar::Right);
    let panel = match position {
        Toolbar::Above => egui::Panel::top(id).exact_size(CHROME_HEIGHT),
        Toolbar::Below => egui::Panel::bottom(id).exact_size(CHROME_HEIGHT),
        Toolbar::Left => egui::Panel::left(id).exact_size(VERTICAL_CHROME_WIDTH),
        Toolbar::Right => egui::Panel::right(id).exact_size(VERTICAL_CHROME_WIDTH),
    };
    let mut intent = None;
    let panel_response = panel
        .resizable(false)
        .frame(
            Frame::new()
                .fill(with_opacity(chrome.surface, opacity))
                .inner_margin(if vertical {
                    Margin::symmetric(6, 6)
                } else {
                    Margin::symmetric(6, 4)
                }),
        )
        .show(ui, |ui| {
            let new_tab_button = |ui: &mut Ui, tip: &str| {
                ui.add(
                    egui::Button::new(RichText::new("+").size(13.0).color(chrome.text_muted))
                        .fill(Color32::TRANSPARENT)
                        .corner_radius(CornerRadius::same(RADIUS_SM))
                        .min_size(vec2(24.0, 22.0)),
                )
                .on_hover_text(tip)
            };

            if vertical {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    let sb_tip = hint_for(hints, &Action::SidebarToggle)
                        .map(|h| format!("Toggle sidebar ({h})"))
                        .unwrap_or_else(|| "Toggle sidebar".to_owned());
                    let resp = toolbar_sidebar_button(
                        ui,
                        chrome,
                        window.sidebar_visible,
                        !config.window.decorations,
                        &sb_tip,
                    );
                    if !config.window.decorations && resp.drag_started() {
                        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
                    } else if resp.clicked() {
                        intent = Some(ChromeIntent::Action(Action::SidebarToggle));
                    }
                    let new_tip = hint_for(hints, &Action::TabNew { host: None })
                        .map(|h| format!("New tab ({h})"))
                        .unwrap_or_else(|| "New tab".to_owned());
                    if new_tab_button(ui, &new_tip).clicked() {
                        intent = Some(ChromeIntent::Action(Action::TabNew { host: None }));
                    }
                    let mut menu_action = None;
                    ui.menu_button(
                        RichText::new("S▾").size(13.0).color(chrome.text_muted),
                        |ui| sessions_menu_body(ui, config, chrome, &mut menu_action),
                    );
                    ui.menu_button(
                        RichText::new("V▾").size(13.0).color(chrome.text_muted),
                        |ui| view_menu_body(ui, hints, chrome, &mut menu_action),
                    );
                    if let Some(act) = menu_action {
                        intent = Some(ChromeIntent::Action(act));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let settings_tip = hint_for(hints, &Action::SettingsOpen)
                            .map(|h| format!("Settings ({h})"))
                            .unwrap_or_else(|| "Settings".to_owned());
                        if toolbar_icon_button(ui, chrome, "⚙", false, &settings_tip).clicked() {
                            intent = Some(ChromeIntent::Action(Action::SettingsOpen));
                        }
                    });
                });
                ui.add_space(4.0);
                let (sep, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                ui.painter()
                    .hline(sep.x_range(), sep.center().y, chrome.hairline());
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .id_salt(("vertical-tabs", window.id))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for (index, tab) in window.tabs.iter().enumerate() {
                            draw_tab_item(
                                ui,
                                index,
                                tab,
                                index == window.active,
                                true,
                                terminals,
                                hints,
                                chrome,
                                &mut intent,
                            );
                        }
                    });
            } else {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let sb_tip = hint_for(hints, &Action::SidebarToggle)
                        .map(|h| format!("Toggle sidebar ({h})"))
                        .unwrap_or_else(|| "Toggle sidebar".to_owned());
                    let resp = toolbar_sidebar_button(
                        ui,
                        chrome,
                        window.sidebar_visible,
                        !config.window.decorations,
                        &sb_tip,
                    );
                    if !config.window.decorations && resp.drag_started() {
                        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
                    } else if resp.clicked() {
                        intent = Some(ChromeIntent::Action(Action::SidebarToggle));
                    }

                    // Reserve compact space on the right for Sessions / View / Settings triggers.
                    let right_cluster_width = 166.0;
                    let tabs_max_width = (ui.available_width() - right_cluster_width).max(90.0);
                    ui.allocate_ui_with_layout(
                        vec2(tabs_max_width, CHROME_HEIGHT - 8.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            egui::ScrollArea::horizontal()
                                .id_salt(("horizontal-tabs", window.id))
                                .scroll_bar_visibility(
                                    egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                                )
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 3.0;
                                        for (index, tab) in window.tabs.iter().enumerate() {
                                            draw_tab_item(
                                                ui,
                                                index,
                                                tab,
                                                index == window.active,
                                                false,
                                                terminals,
                                                hints,
                                                chrome,
                                                &mut intent,
                                            );
                                        }
                                        let new_tip =
                                            hint_for(hints, &Action::TabNew { host: None })
                                                .map(|h| format!("New tab ({h})"))
                                                .unwrap_or_else(|| "New tab".to_owned());
                                        if new_tab_button(ui, &new_tip).clicked() {
                                            intent = Some(ChromeIntent::Action(Action::TabNew {
                                                host: None,
                                            }));
                                        }
                                    });
                                });
                        },
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        let settings_tip = hint_for(hints, &Action::SettingsOpen)
                            .map(|h| format!("Settings ({h})"))
                            .unwrap_or_else(|| "Settings".to_owned());
                        if toolbar_icon_button(ui, chrome, "⚙", false, &settings_tip).clicked() {
                            intent = Some(ChromeIntent::Action(Action::SettingsOpen));
                        }
                        let mut menu_action = None;
                        ui.menu_button(RichText::new("View").color(chrome.text_muted), |ui| {
                            view_menu_body(ui, hints, chrome, &mut menu_action)
                        });
                        ui.menu_button(RichText::new("Sessions").color(chrome.text_muted), |ui| {
                            sessions_menu_body(ui, config, chrome, &mut menu_action)
                        });
                        if let Some(act) = menu_action {
                            intent = Some(ChromeIntent::Action(act));
                        }
                    });
                });
            }
        });

    let rect = panel_response.response.rect;
    match position {
        Toolbar::Above => draw_hairline_bottom(ui, rect, chrome.edge),
        Toolbar::Below => draw_hairline_top(ui, rect, chrome.edge),
        Toolbar::Left => draw_hairline_right(ui, rect, chrome.edge),
        Toolbar::Right => draw_hairline_left(ui, rect, chrome.edge),
    }
    intent
}

/// Subtle unobtrusive corner menu shown only when `auto_hide_tab_bar` hides the docked chrome bar.
pub(super) fn hidden_chrome_trigger(
    ctx: &egui::Context,
    window_id: u64,
    canvas: Rect,
    config: &Config,
    hints: &BTreeMap<String, String>,
    chrome: Chrome,
) -> Option<Action> {
    let mut action = None;
    let pos = pos2(
        (canvas.right() - 36.0).max(canvas.left() + 6.0),
        canvas.top() + 8.0,
    );
    egui::Area::new(egui::Id::unique(("hidden-chrome-trigger", window_id)))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            Frame::new()
                .fill(chrome.surface_raised.gamma_multiply(0.82))
                .stroke(Stroke::new(1.0, chrome.edge))
                .corner_radius(CornerRadius::same(RADIUS_SM))
                .inner_margin(Margin::symmetric(4, 2))
                .show(ui, |ui| {
                    let trigger = ui.button(RichText::new("⋯").size(13.0).color(chrome.text_muted));
                    let popup_frame = Frame::popup(ui.style());
                    let max_height = ctx.content_rect().bottom()
                        - trigger.rect.bottom()
                        - popup_frame.total_margin().sum().y;
                    egui::Popup::menu(&trigger)
                        .align(egui::RectAlign::BOTTOM_END)
                        .align_alternatives(&[])
                        .frame(popup_frame)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| {
                            ui.set_max_height(max_height.max(0.0));
                            for (label, command) in [
                                ("New tab", Action::TabNew { host: None }),
                                ("Toggle sidebar", Action::SidebarToggle),
                                ("Settings…", Action::SettingsOpen),
                            ] {
                                if menu_item(ui, chrome, label, hint_for(hints, &command)) {
                                    action = Some(command);
                                }
                            }
                            menu_divider(ui, chrome);
                            egui::ScrollArea::vertical().show(ui, |ui| {
                                egui::CollapsingHeader::new("Sessions")
                                    .show_background(true)
                                    .show(ui, |ui| {
                                        sessions_menu_body(ui, config, chrome, &mut action)
                                    });
                                egui::CollapsingHeader::new("View")
                                    .show_background(true)
                                    .show(ui, |ui| view_menu_body(ui, hints, chrome, &mut action));
                            });
                            if action.is_some() {
                                ui.close();
                            }
                        });
                });
        });
    action
}

#[cfg(test)]
mod tests;
