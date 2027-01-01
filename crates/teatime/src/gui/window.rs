//! Compose a terminal window and its overlays, keeping focus changes ahead of pane input.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Frame, Key, Margin, Order, Rect, RichText, Stroke, Ui,
    ViewportCommand, ViewportId, pos2, vec2,
};

use super::{
    App, ReadJob, ResultEvent,
    chrome::{ChromeIntent, chrome_bar, hidden_chrome_trigger, should_show_chrome},
    layout::{Pane, Session, Window},
    panes::PaneView,
    preferences::settings_close_key,
    settings::{self, selected_theme},
    shortcuts::updates_pane_focus,
    sidebar::{SidebarIntent, sidebar},
    terminal::{SearchMatch, Status, Terminal, with_opacity},
    theme::{Chrome, RADIUS_MD, RADIUS_SM, primary_button, status_dot},
};
use crate::{action::Action, keybind::KeyStroke};

fn terminal_window_title<'a>(terminal_title: Option<&'a str>, shell_title: &'a str) -> &'a str {
    terminal_title
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or(shell_title)
}

fn update_geometry(window: &mut Window, ctx: &egui::Context) {
    ctx.input(|input| {
        let viewport = input.viewport();
        let maximized = viewport.maximized.unwrap_or(false);
        window.geometry.maximized = maximized;
        if !maximized && !viewport.fullscreen.unwrap_or(false) {
            if let Some(inner) = viewport.inner_rect {
                let size = inner.size();
                if size.x >= 100. && size.y >= 100. {
                    window.geometry.size = [size.x, size.y];
                }
            }
            if let Some(outer) = viewport.outer_rect {
                window.geometry.position = Some([outer.min.x, outer.min.y]);
            }
        }
    });
}

impl App {
    pub(super) fn update_window_title(&mut self, ctx: &egui::Context, index: usize) {
        let window_id = self.desktop.windows[index].id;
        let terminal_title = self
            .active(index)
            .and_then(|session| self.terminals.get(&session))
            .and_then(Terminal::title);
        let title = terminal_window_title(terminal_title.as_deref(), &self.shell_title);
        // Winit does not report the current native title on X11.
        if self.window_titles.get(&window_id).map(String::as_str) != Some(title) {
            let title = title.to_owned();
            self.window_titles.insert(window_id, title.clone());
            ctx.send_viewport_cmd(ViewportCommand::Title(title));
        }
    }

    pub(super) fn show_window(&mut self, ui: &mut Ui, index: usize) -> Option<Action> {
        let ctx = ui.ctx().clone();
        let window_id = self.desktop.windows[index].id;
        update_geometry(&mut self.desktop.windows[index], &ctx);
        let drag = self.pane_drags.entry(window_id).or_default();
        drag.consume_escape(&ctx);
        if let Some(view) = &mut self.settings_view
            && view.window_id == window_id
            && (view.in_terminal || ctx.input(|input| input.viewport().fullscreen == Some(true)))
        {
            drag.hide(&ctx);
            if !view.in_terminal {
                view.in_terminal = true;
                ctx.request_repaint_of(ViewportId::ROOT);
            }
            if settings_close_key(&ctx) || settings::show_close_bar(ui, self.chrome) {
                self.settings_view = None;
                if let Some(terminal) = self.active(index).and_then(|s| self.terminals.get_mut(&s))
                {
                    terminal.request_focus();
                }
                ctx.request_repaint();
            } else {
                self.show_settings_ui(ui);
            }
            return None;
        }

        let opacity = self.opacity();
        let mut key_action = None;
        for action in self.consume_keyboard(&ctx, window_id) {
            // Deferred shortcuts (including zoom and tab changes) can arrive
            // in the same frame as a release. Never commit over that action.
            if let Some(drag) = self.pane_drags.get_mut(&window_id).filter(|d| d.captured()) {
                if action == Action::ClipboardPaste {
                    continue;
                }
                drag.cancel();
            }
            if updates_pane_focus(&action) {
                self.dispatch(&ctx, ui, index, action);
            } else {
                key_action = Some(action);
            }
        }
        let previous_active = self.active(index);
        let pending_prefix = self.dispatcher.pending_prefix(Instant::now());

        let chrome_visible = should_show_chrome(&self.desktop.windows[index], &self.config);
        let window = &mut self.desktop.windows[index];
        let mut toolbar_action = None;
        let mut close_tab_index = None;
        if chrome_visible {
            match chrome_bar(
                ui,
                window,
                &self.config,
                &self.terminals,
                &self.shortcut_hints,
                self.chrome,
                opacity,
            ) {
                Some(ChromeIntent::Action(act)) => toolbar_action = Some(act),
                Some(ChromeIntent::CloseTab(tab_idx)) => close_tab_index = Some(tab_idx),
                None => {}
            }
        }
        if let Some(tab) = close_tab_index.and_then(|index| window.remove_tab(index)) {
            let mut leaves = Vec::new();
            tab.root.collect(&mut leaves);
            for session in leaves {
                self.terminals.remove(session);
            }
        }

        let mut sidebar_action = None;
        if self.desktop.windows[index].sidebar_visible {
            let window = &mut self.desktop.windows[index];
            let intent = sidebar(
                ui,
                window,
                &self.config,
                &self.terminals,
                self.chrome,
                opacity,
                previous_active.as_ref(),
            );
            match intent {
                Some(SidebarIntent::Focus(tab_idx, session)) => {
                    window.select_tab(tab_idx);
                    self.focus_pane(window_id, session);
                }
                Some(SidebarIntent::Action(act)) => sidebar_action = Some(act),
                None => {}
            }
        }
        let active = self.active(index);
        if active != previous_active
            && let Some(terminal) = active
                .as_ref()
                .and_then(|session| self.terminals.get_mut(session))
        {
            terminal.request_focus();
        }
        let status = active
            .as_ref()
            .and_then(|session| self.terminals.get(session))
            .map(Terminal::status);

        let mut action = key_action.or(toolbar_action).or(sidebar_action);
        let mut pane_action = None;
        let overlay_active = self.pane_overlay == Some(window_id);
        let mut close_find = false;

        let attachment = active
            .as_ref()
            .and_then(|s| self.terminals.get(s))
            .and_then(Terminal::attachment);
        let launch_search = self
            .find
            .as_mut()
            .filter(|find| find.window_id == window_id)
            .and_then(|find| find.next_search(attachment));
        if let (Some(session), Some((source, query, case_sensitive, regex))) =
            (active.as_ref(), launch_search)
        {
            let job = ReadJob {
                id: self.next_job(),
                window_id,
                attachment: source,
            };
            if let Some(find) = &mut self.find {
                find.job = job.id;
            }
            let connection = self.connection(session.host.as_deref());
            let name = session.name.parse();
            self.spawn(&ctx, async move {
                let result = async {
                    connection
                        .search(source.target(name?), query, case_sensitive, regex, 1000)
                        .await
                }
                .await;
                ResultEvent::Search(job, result)
            });
        }

        // Resolve search matches from server results (scrollback + live) or fallback to local live screen.
        let (search_matches, search_total_scrollback, search_truncated): (
            Vec<SearchMatch>,
            Option<u32>,
            bool,
        ) = if let Some(find) = &self.find
            && find.window_id == window_id
            && find.last_dispatched.is_some()
        {
            if let Some(results) = &find.results {
                let matches = results
                    .hits
                    .iter()
                    .map(|h| SearchMatch {
                        line: h.line,
                        col: h.col,
                        len: h.len,
                    })
                    .collect();
                (matches, Some(results.total_scrollback), results.truncated)
            } else if find.error.is_none() && !find.regex && !find.case_sensitive {
                let local = active
                    .as_ref()
                    .and_then(|s| self.terminals.get(s))
                    .map(|t| t.search_matches(&find.query))
                    .unwrap_or_default();
                (local, None, false)
            } else {
                (Vec::new(), None, false)
            }
        } else {
            (Vec::new(), None, false)
        };
        let mut jump_to_match = false;
        if let Some(find) = &mut self.find
            && find.window_id == window_id
            && !search_matches.is_empty()
        {
            find.current %= search_matches.len();
            if find.pending_scroll {
                find.pending_scroll = false;
                jump_to_match = true;
            }
        }
        let mut active_search_idx = self
            .find
            .as_ref()
            .filter(|f| f.window_id == window_id)
            .map_or(0, |f| f.current);

        let accept_input = !overlay_active
            && self.popup.is_none()
            && !self.find.as_ref().is_some_and(|f| f.window_id == window_id);

        // Edge-to-edge terminal canvas: zero wasted outer margin.
        let mut moved = None;
        let mut split_visible = false;
        let mut canvas_rect = ui.available_rect_before_wrap();
        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ui, |ui| {
                canvas_rect = ui.available_rect_before_wrap();
                if canvas_rect.width() > 1.0 && canvas_rect.height() > 1.0 {
                    self.canvas_sizes
                        .insert(window_id, [canvas_rect.width(), canvas_rect.height()]);
                }
                let window = &mut self.desktop.windows[index];
                let drag = self.pane_drags.entry(window_id).or_default();
                if let Some(tab) = window.tabs.get_mut(window.active) {
                    let theme = selected_theme(ui.ctx(), &self.config);
                    let mut leaves = Vec::new();
                    tab.root.collect(&mut leaves);
                    let pane_numbers: BTreeMap<Session, usize> = if overlay_active {
                        leaves
                            .iter()
                            .enumerate()
                            .map(|(i, s)| ((*s).clone(), i + 1))
                            .collect()
                    } else {
                        BTreeMap::new()
                    };
                    let zoomed = tab.zoomed.clone();
                    let is_split = zoomed.is_none() && leaves.len() > 1;
                    split_visible = is_split;
                    let find_open = self.find.as_ref().is_some_and(|f| f.window_id == window_id);
                    let mut view = PaneView {
                        #[cfg(target_os = "linux")]
                        batch: self.renderer.as_mut().and_then(|renderer| {
                            let terminal = &self.config.terminal;
                            renderer.batch(
                                ui.ctx(),
                                terminal.font_size,
                                terminal.line_height,
                                opacity,
                            )
                        }),
                        config: &self.config,
                        theme,
                        opacity,
                        active: active.as_ref(),
                        focused: None,
                        context_action: None,
                        open_link: None,
                        terminals: &mut self.terminals,
                        shortcut_hints: &self.shortcut_hints,
                        chrome: self.chrome,
                        accept_input,
                        find_open,
                        pane_numbers: &pane_numbers,
                        search: attachment
                            .filter(|_| !search_matches.is_empty())
                            .map(|source| (source, search_matches.as_slice(), active_search_idx)),
                        search_total_scrollback,
                        zoomed: zoomed.is_some(),
                        is_split,
                    };
                    if let Some(zoomed_session) = zoomed {
                        let mut zoomed_pane = Pane::Terminal(zoomed_session);
                        view.show(ui, &mut zoomed_pane, canvas_rect, drag, window.active);
                    } else {
                        moved = view.show(ui, &mut tab.root, canvas_rect, drag, window.active);
                    }
                    if let Some(session) = view.focused {
                        self.focused.insert(window_id, session);
                        if overlay_active {
                            self.pane_overlay = None;
                        }
                    }
                    if let Some(ctx_action) = view.context_action {
                        pane_action = Some(ctx_action);
                    }
                    if let Some(uri) = view.open_link {
                        self.browser.open(&ctx, self.runtime.handle(), uri);
                    }
                } else {
                    drag.hide(&ctx);
                    ui.painter().rect_filled(
                        canvas_rect,
                        0,
                        with_opacity(self.chrome.base, opacity),
                    );
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space((canvas_rect.height() * 0.36).max(20.0));
                            ui.label(
                                RichText::new("No open terminal")
                                    .size(16.0)
                                    .color(self.chrome.text_muted),
                            );
                            ui.add_space(10.0);
                            if ui
                                .add(
                                    primary_button(self.chrome, "New terminal")
                                        .min_size(vec2(132.0, 32.0)),
                                )
                                .clicked()
                            {
                                pane_action = Some(Action::TabNew { host: None });
                            }
                        });
                    });
                }
            });

        if let Some(source) = moved {
            self.focus_pane(window_id, source);
            ctx.request_repaint();
        }

        // Floating Find overlay — never shifts layout or resizes the PTY grid.
        if let Some(find) = &mut self.find
            && find.window_id == window_id
        {
            let find_width = 430.0_f32.min((canvas_rect.width() - 24.0).max(260.0));
            let find_pos = pos2(
                (canvas_rect.right() - find_width - 12.0).max(canvas_rect.left() + 8.0),
                canvas_rect.top() + 10.0,
            );
            let chrome = self.chrome;
            egui::Area::new(egui::Id::unique(("floating-find", window_id)))
                .order(Order::Foreground)
                .fixed_pos(find_pos)
                .show(&ctx, |ui| {
                    Frame::new()
                        .fill(chrome.surface_raised)
                        .stroke(Stroke::new(1.0, chrome.edge_strong))
                        .corner_radius(CornerRadius::same(RADIUS_MD))
                        .inner_margin(Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.set_min_width(find_width);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                let edit = ui.add(
                                    egui::TextEdit::singleline(&mut find.query)
                                        .hint_text("Find in scrollback & screen…")
                                        .desired_width((find_width - 210.0).max(110.0)),
                                );
                                if find.focus {
                                    edit.request_focus();
                                    find.focus = false;
                                }
                                let toggle_btn =
                                    |ui: &mut Ui, active: bool, label: &str, tip: &str| {
                                        ui.add(
                                            egui::Button::new(
                                                RichText::new(label).monospace().size(11.5).color(
                                                    if active {
                                                        chrome.accent
                                                    } else {
                                                        chrome.text_muted
                                                    },
                                                ),
                                            )
                                            .fill(if active {
                                                chrome.accent_subtle
                                            } else {
                                                Color32::TRANSPARENT
                                            })
                                            .stroke(if active {
                                                Stroke::new(1.0, chrome.accent)
                                            } else {
                                                Stroke::NONE
                                            })
                                            .corner_radius(CornerRadius::same(RADIUS_SM))
                                            .min_size(vec2(26.0, 22.0)),
                                        )
                                        .on_hover_text(tip)
                                        .clicked()
                                    };
                                if toggle_btn(ui, find.case_sensitive, "Aa", "Case sensitive") {
                                    find.case_sensitive = !find.case_sensitive;
                                }
                                if toggle_btn(ui, find.regex, ".*", "Regular expression") {
                                    find.regex = !find.regex;
                                }
                                let count = search_matches.len();
                                if let Some(err) = &find.error {
                                    ui.label(
                                        RichText::new(err).size(11.5).color(chrome.status_danger),
                                    );
                                } else if count > 0 {
                                    let suffix = if search_truncated { "+" } else { "" };
                                    ui.label(
                                        RichText::new(format!(
                                            "{}/{count}{suffix}",
                                            find.current + 1
                                        ))
                                        .monospace()
                                        .size(11.5)
                                        .color(chrome.text_muted),
                                    );
                                } else if !find.query.is_empty() {
                                    ui.label(
                                        RichText::new("0/0")
                                            .monospace()
                                            .size(11.5)
                                            .color(chrome.text_faint),
                                    );
                                }
                                let nav_btn = |ui: &mut Ui, label: &str, tip: &str| {
                                    ui.add(
                                        egui::Button::new(
                                            RichText::new(label)
                                                .size(12.0)
                                                .color(chrome.text_muted),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE)
                                        .min_size(vec2(22.0, 22.0)),
                                    )
                                    .on_hover_text(tip)
                                    .clicked()
                                };
                                if nav_btn(ui, "↑", "Previous match (Shift+Enter)") && count > 0 {
                                    find.current = (find.current + count - 1) % count;
                                    active_search_idx = find.current;
                                    jump_to_match = true;
                                }
                                if nav_btn(ui, "↓", "Next match (Enter)") && count > 0 {
                                    find.current = (find.current + 1) % count;
                                    active_search_idx = find.current;
                                    jump_to_match = true;
                                }
                                if edit.lost_focus()
                                    && ui.input(|i| i.key_pressed(Key::Enter))
                                    && count > 0
                                {
                                    if ui.input(|i| i.modifiers.shift) {
                                        find.current = (find.current + count - 1) % count;
                                    } else {
                                        find.current = (find.current + 1) % count;
                                    }
                                    active_search_idx = find.current;
                                    jump_to_match = true;
                                    edit.request_focus();
                                }
                                if nav_btn(ui, "×", "Close (Esc)")
                                    || ui.input(|i| i.key_pressed(Key::Escape))
                                {
                                    close_find = true;
                                }
                            });
                        });
                });
        }

        if jump_to_match
            && let Some(total_sb) = search_total_scrollback
            && let Some(hit) = search_matches.get(active_search_idx)
            && let Some(session) = active.as_ref()
            && let Some(terminal) = self.terminals.get_mut(session)
            && attachment == terminal.attachment()
        {
            terminal.scroll_to_line(hit.line, total_sb);
        }

        // Minimal corner trigger when auto-hide single-tab bar is active.
        if !chrome_visible {
            // Leave the upper-right pane grip and scroll button unobstructed.
            let mut trigger_area = canvas_rect;
            if split_visible {
                trigger_area.min.y += 32.;
            }
            let corner_action = hidden_chrome_trigger(
                &ctx,
                window_id,
                trigger_area,
                &self.config,
                &self.shortcut_hints,
                self.chrome,
            );
            action = action.or(corner_action);
        }

        // Floating prefix chord & connection/exit pills — never shift layout or resize PTY.
        let pill_action = floating_status_pills(
            &ctx,
            window_id,
            canvas_rect,
            self.chrome,
            pending_prefix,
            status.as_ref(),
            active.as_ref(),
            self.config.terminal.notify_on_exit,
        );
        action = action.or(pill_action);

        if close_find {
            self.find = None;
        }
        if index == 0 {
            self.status_overlay(&ctx);
        }
        action = action.or(pane_action);
        action
    }

    fn status_overlay(&self, ctx: &egui::Context) {
        let (notice, is_error) = if let Some((message, _)) = self
            .notice
            .as_ref()
            .filter(|(_, since)| since.elapsed() < Duration::from_secs(5))
        {
            (Some(message.as_str()), false)
        } else if let Some(err) = self
            .config_error
            .as_deref()
            .or(self.desktop_error.as_deref())
        {
            (Some(err), true)
        } else {
            (None, false)
        };
        if let Some(notice) = notice {
            let chrome = self.chrome;
            egui::Area::new(egui::Id::unique("notice"))
                .anchor(Align2::RIGHT_BOTTOM, [-14.0, -14.0])
                .order(Order::Foreground)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(chrome.surface_raised)
                        .stroke(Stroke::new(
                            1.0,
                            if is_error {
                                chrome.status_danger.gamma_multiply(0.65)
                            } else {
                                chrome.edge_strong
                            },
                        ))
                        .corner_radius(CornerRadius::same(RADIUS_MD))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                status_dot(
                                    ui,
                                    if is_error {
                                        chrome.status_danger
                                    } else {
                                        chrome.accent
                                    },
                                    7.0,
                                );
                                ui.label(RichText::new(notice).size(12.5).color(chrome.text));
                            });
                        });
                });
            ctx.request_repaint_after(Duration::from_secs(5));
        }
    }
}

/// Floating prefix chord & connection/exit pills anchored cleanly over the terminal
/// without shifting layout or resizing the PTY grid.
#[allow(clippy::too_many_arguments)]
fn floating_status_pills(
    ctx: &egui::Context,
    window_id: u64,
    canvas: Rect,
    chrome: Chrome,
    pending_prefix: Option<KeyStroke>,
    status: Option<&Status>,
    active: Option<&Session>,
    notify_on_exit: bool,
) -> Option<Action> {
    let status_info = status.and_then(|s| match s {
        Status::Attached | Status::Reconnecting => None,
        Status::Connecting => Some(("Connecting…".to_owned(), chrome.status_warn, false)),
        Status::Exited(code) if notify_on_exit => {
            Some((format!("Shell exited ({code})"), chrome.text_muted, true))
        }
        Status::Exited(_) => None,
        Status::Failed { message, .. } => Some((message.clone(), chrome.status_danger, true)),
    });
    if pending_prefix.is_none() && status_info.is_none() {
        return None;
    }
    let mut action = None;
    let anchor = pos2(
        canvas.left() + 12.0,
        (canvas.bottom() - 40.0).max(canvas.top() + 8.0),
    );
    egui::Area::new(egui::Id::unique(("floating-pills", window_id)))
        .order(Order::Foreground)
        .fixed_pos(anchor)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if let Some(prefix) = pending_prefix {
                    Frame::new()
                        .fill(chrome.surface_raised)
                        .stroke(Stroke::new(1.0, chrome.accent))
                        .corner_radius(CornerRadius::same(RADIUS_MD))
                        .inner_margin(Margin::symmetric(10, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                status_dot(ui, chrome.accent, 6.0);
                                ui.label(
                                    RichText::new(format!("PREFIX · {prefix}"))
                                        .monospace()
                                        .size(11.5)
                                        .strong()
                                        .color(chrome.text),
                                );
                            });
                        });
                }
                if let Some((text, dot, can_reconnect)) = status_info {
                    Frame::new()
                        .fill(chrome.surface_raised)
                        .stroke(Stroke::new(1.0, chrome.edge_strong))
                        .corner_radius(CornerRadius::same(RADIUS_MD))
                        .inner_margin(Margin::symmetric(10, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                status_dot(ui, dot, 6.5);
                                ui.label(RichText::new(text).size(12.0).color(chrome.text))
                                    .on_hover_text(
                                        active.map_or("", |session| session.name.as_str()),
                                    );
                                if can_reconnect
                                    && ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Reconnect")
                                                    .size(11.5)
                                                    .color(chrome.accent),
                                            )
                                            .fill(chrome.accent_subtle)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(CornerRadius::same(RADIUS_SM))
                                            .min_size(vec2(68.0, 20.0)),
                                        )
                                        .clicked()
                                {
                                    action = Some(Action::PaneReconnect);
                                }
                            });
                        });
                }
            });
        });
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_window_title_uses_the_focused_title_or_shell_path() {
        let shell = "/usr/bin/zsh";
        assert_eq!(terminal_window_title(Some("  Editor  "), shell), "Editor");
        assert_eq!(terminal_window_title(Some("  "), shell), shell);
        assert_eq!(terminal_window_title(None, shell), shell);
    }
}
