//! Local and remote session lists and their focus and action requests.

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, Rect, RichText,
    Sense, Stroke, Ui, pos2, vec2,
};

use super::{
    layout::{Session, Window},
    terminal::{Status, Terminal, with_opacity},
    theme::{Chrome, RADIUS_SM, SIDEBAR_WIDTH, draw_hairline_right},
};
use crate::{
    action::{Action, SplitDirection},
    config::Config,
};

pub(super) enum SidebarIntent {
    Focus(usize, Session),
    Action(Action),
}

pub(super) fn sidebar(
    ui: &mut Ui,
    window: &Window,
    config: &Config,
    terminals: &BTreeMap<Session, Terminal>,
    chrome: Chrome,
    opacity: f32,
    active: Option<&Session>,
) -> Option<SidebarIntent> {
    let mut intent = None;
    let panel = egui::Panel::left(egui::Id::unique(("host-sidebar", window.id)))
        .exact_size(SIDEBAR_WIDTH)
        .resizable(false)
        .frame(
            Frame::new()
                .fill(with_opacity(chrome.surface, opacity))
                .inner_margin(Margin::symmetric(10, 10)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Workspace")
                        .size(13.0)
                        .strong()
                        .color(chrome.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("×").size(14.0).color(chrome.text_muted),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .min_size(vec2(22.0, 22.0)),
                        )
                        .on_hover_text("Hide sidebar")
                        .clicked()
                    {
                        intent = Some(SidebarIntent::Action(Action::SidebarToggle));
                    }
                });
            });
            ui.add_space(6.0);

            // Collect all open sessions per host across tabs of this window.
            let mut local_entries: Vec<(usize, Session)> = Vec::new();
            let mut remote_entries: BTreeMap<String, Vec<(usize, Session)>> = BTreeMap::new();
            for (tab_idx, tab) in window.tabs.iter().enumerate() {
                let mut leaves = Vec::new();
                tab.root.collect(&mut leaves);
                for session in leaves {
                    match &session.host {
                        None => local_entries.push((tab_idx, session.clone())),
                        Some(host) => remote_entries
                            .entry(host.clone())
                            .or_default()
                            .push((tab_idx, session.clone())),
                    }
                }
            }

            let action_icon = |ui: &mut Ui, icon: &str, tip: &str| {
                ui.add(
                    egui::Button::new(RichText::new(icon).size(12.0).color(chrome.text_muted))
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(RADIUS_SM))
                        .min_size(vec2(20.0, 20.0)),
                )
                .on_hover_text(tip)
                .clicked()
            };

            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                // Local host group
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("LOCAL")
                            .size(10.5)
                            .strong()
                            .color(chrome.text_faint),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if action_icon(ui, "+", "New local tab") {
                            intent = Some(SidebarIntent::Action(Action::TabNew { host: None }));
                        }
                        if action_icon(ui, "↗", "Attach existing local session") {
                            intent =
                                Some(SidebarIntent::Action(Action::SessionsPick { host: None }));
                        }
                    });
                });
                if local_entries.is_empty() {
                    ui.label(
                        RichText::new("No open local panes")
                            .size(12.0)
                            .color(chrome.text_faint),
                    );
                } else {
                    for (tab_idx, session) in &local_entries {
                        sidebar_entry(
                            ui,
                            *tab_idx,
                            session,
                            active == Some(session),
                            terminals.get(session).map(Terminal::status),
                            chrome,
                            &mut intent,
                        );
                    }
                }

                // Remote hosts (configured + any ad-hoc open SSH/Tailscale host)
                let mut all_hosts: Vec<(String, String)> = config
                    .remote_hosts
                    .iter()
                    .map(|r| (r.label.clone(), r.host.clone()))
                    .collect();
                let known: BTreeSet<String> = all_hosts.iter().map(|(_, h)| h.clone()).collect();
                for host in remote_entries.keys() {
                    if !known.contains(host) {
                        all_hosts.push((host.clone(), host.clone()));
                    }
                }

                if !all_hosts.is_empty() {
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("REMOTE HOSTS")
                            .size(10.5)
                            .strong()
                            .color(chrome.text_faint),
                    );
                    ui.add_space(2.0);
                }
                for (label, host) in all_hosts {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&label).size(12.5).strong().color(chrome.text))
                            .on_hover_text(&host);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            if action_icon(ui, "+", &format!("New shell on {label}")) {
                                intent = Some(SidebarIntent::Action(Action::TabNew {
                                    host: Some(host.clone()),
                                }));
                            }
                            if action_icon(ui, "⬌", &format!("Split active pane with {label}")) {
                                intent = Some(SidebarIntent::Action(Action::PaneSplit {
                                    direction: SplitDirection::Right,
                                    host: Some(host.clone()),
                                }));
                            }
                            if action_icon(ui, "↗", &format!("Attach session on {label}")) {
                                intent = Some(SidebarIntent::Action(Action::SessionsPick {
                                    host: Some(host.clone()),
                                }));
                            }
                        });
                    });
                    if let Some(entries) = remote_entries.get(&host) {
                        for (tab_idx, session) in entries {
                            sidebar_entry(
                                ui,
                                *tab_idx,
                                session,
                                active == Some(session),
                                terminals.get(session).map(Terminal::status),
                                chrome,
                                &mut intent,
                            );
                        }
                    } else {
                        ui.label(
                            RichText::new("No open panes")
                                .size(11.5)
                                .color(chrome.text_faint),
                        );
                    }
                }
            });
        });
    draw_hairline_right(ui, panel.response.rect, chrome.edge);
    intent
}

fn sidebar_entry(
    ui: &mut Ui,
    tab_idx: usize,
    session: &Session,
    is_active: bool,
    status: Option<Status>,
    chrome: Chrome,
    intent: &mut Option<SidebarIntent>,
) {
    let dot_color = match status {
        Some(Status::Attached) => chrome.status_ok,
        Some(Status::Connecting | Status::Reconnecting) => chrome.status_warn,
        Some(Status::Exited(_)) => chrome.text_faint,
        Some(Status::Failed { .. }) | None => chrome.status_danger,
    };
    let short = if session.name.starts_with("shell-") {
        format!(
            "Tab {} · {}",
            tab_idx + 1,
            &session.name[..session.name.len().min(12)]
        )
    } else {
        format!("Tab {} · {}", tab_idx + 1, session.name)
    };
    let desired = vec2(ui.available_width(), 26.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    if is_active {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_SM), chrome.surface_raised);
        ui.painter().vline(
            rect.left() + 1.0,
            (rect.top() + 5.0)..=(rect.bottom() - 5.0),
            Stroke::new(2.0, chrome.accent),
        );
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_SM), chrome.surface_hover);
    }
    ui.painter()
        .circle_filled(pos2(rect.left() + 11.0, rect.center().y), 3.0, dot_color);
    let text_color = if is_active {
        chrome.text
    } else {
        chrome.text_muted
    };
    let text_clip = Rect::from_min_max(
        pos2(rect.left() + 20.0, rect.top()),
        pos2(rect.right() - 6.0, rect.bottom()),
    );
    ui.painter().with_clip_rect(text_clip).text(
        pos2(rect.left() + 20.0, rect.center().y),
        Align2::LEFT_CENTER,
        short,
        FontId::proportional(12.5),
        text_color,
    );
    if response
        .on_hover_text(&session.name)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
    {
        *intent = Some(SidebarIntent::Focus(tab_idx, session.clone()));
    }
}
