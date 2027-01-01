//! Apply desktop actions to the layout, active terminal and native windows.

use std::time::Instant;

use eframe::egui::{self, Ui, ViewportCommand, ViewportId};

use super::{
    App, FindState, Popup, ReadJob, ResultEvent, SettingsView,
    layout::{Axis, RESIZE_STEP},
    terminal::{Launch, Terminal},
    window_viewport,
};
use crate::{
    action::{Action, SplitDirection},
    client::Client,
    keybind::encode_key_spec,
};

impl App {
    pub(super) fn dispatch(&mut self, ctx: &egui::Context, ui: &Ui, index: usize, action: Action) {
        let window_id = self.desktop.windows[index].id;
        let previous_active = self.active(index);
        match action {
            Action::TabNew { host } => {
                if !self.room_for_pane() {
                    return;
                }
                let session = self.desktop.next_shell_session(host);
                self.desktop.windows[index].add(session.clone());
                self.focused.insert(window_id, session.clone());
                self.new_terminal(ctx, session, previous_active.as_ref());
            }
            Action::TabGoto { index: one_based } => {
                if let Some(zero_based) = one_based.checked_sub(1) {
                    self.desktop.windows[index].select_tab(zero_based);
                    self.pane_overlay = None;
                }
            }
            Action::TabNext => {
                self.desktop.windows[index].next_tab();
                self.pane_overlay = None;
            }
            Action::TabPrevious => {
                self.desktop.windows[index].previous_tab();
                self.pane_overlay = None;
            }
            Action::TabLast => {
                self.desktop.windows[index].select_last_tab();
                self.pane_overlay = None;
            }
            Action::TabMove { direction } => {
                self.desktop.windows[index].move_active_tab(direction);
                self.pane_overlay = None;
            }
            Action::TabClose => {
                let removed = self.desktop.windows[index].close_active_tab();
                for session in removed {
                    self.terminals.remove(&session);
                }
                self.pane_overlay = None;
            }
            Action::TabRename { title } => {
                if let Some(title) = title {
                    self.desktop.windows[index].rename_active_tab(Some(title));
                } else if let Some(tab) = self.desktop.windows[index]
                    .tabs
                    .get(self.desktop.windows[index].active)
                {
                    let draft = tab.title.clone().unwrap_or_default();
                    self.popup = Some(Popup::RenameTab {
                        window: index,
                        draft,
                        focus: true,
                    });
                }
            }
            Action::WindowNew => {
                let _ = self.open_window(ctx, previous_active.as_ref());
            }
            Action::SessionsPick { host } => {
                let connection = self.connection(host.as_deref());
                self.popup = Some(Popup::Sessions {
                    window: index,
                    host,
                    entries: None,
                    error: None,
                });
                let job = self.next_job();
                self.spawn(ctx, async move {
                    let result = async {
                        connection.prepare().await?;
                        Client::list_with_timeout(&connection.target, crate::client::IO_TIMEOUT)
                            .await
                    }
                    .await;
                    ResultEvent::Sessions(job, result)
                });
            }
            Action::SessionRename { name } => {
                if let Some(active) = previous_active.as_ref() {
                    if let Some(raw) = name {
                        match raw.parse::<teatime_protocol::Name>() {
                            Ok(new_name) => {
                                self.request_session_rename(ctx, active.clone(), new_name)
                            }
                            Err(error) => {
                                self.notice = Some((error.to_string(), Instant::now()));
                            }
                        }
                    } else {
                        let draft = active.name.clone();
                        self.popup = Some(Popup::RenameSession {
                            session: active.clone(),
                            draft,
                            error: None,
                            focus: true,
                        });
                    }
                }
            }
            Action::PaneSplit { direction, host } => {
                if let Some(current) = &previous_active
                    && self.room_for_pane()
                {
                    let canvas = self
                        .canvas_sizes
                        .get(&window_id)
                        .copied()
                        .unwrap_or(self.desktop.windows[index].geometry.size);
                    let target_host = host.or_else(|| current.host.clone());
                    let session = self.desktop.next_shell_session(target_host);
                    let window = &mut self.desktop.windows[index];
                    if let Some(tab) = window.tabs.get_mut(window.active) {
                        let axis = match direction {
                            SplitDirection::Right => Axis::Horizontal,
                            SplitDirection::Down => Axis::Vertical,
                            SplitDirection::Auto => {
                                tab.root.auto_split_axis(current, canvas[0], canvas[1])
                            }
                        };
                        tab.zoomed = None;
                        if tab.root.split(current, session.clone(), axis) {
                            self.new_terminal(ctx, session.clone(), Some(current));
                            self.focus_pane(window_id, session);
                        }
                    }
                }
            }
            Action::PaneFocus { direction } => {
                if let Some(current) = self.active(index)
                    && let Some(tab) = self.desktop.windows[index]
                        .tabs
                        .get(self.desktop.windows[index].active)
                    && tab.zoomed.is_none()
                    && let Some(next) = tab.root.neighbor(&current, direction)
                {
                    self.focus_pane(window_id, next);
                }
            }
            Action::PaneFocusNext => {
                if let Some(current) = self.active(index)
                    && let Some(tab) = self.desktop.windows[index]
                        .tabs
                        .get(self.desktop.windows[index].active)
                    && tab.zoomed.is_none()
                    && let Some(next) = tab.root.focus_next(&current)
                {
                    self.focus_pane(window_id, next);
                }
            }
            Action::PaneFocusPrevious => {
                if let Some(current) = self.active(index)
                    && let Some(tab) = self.desktop.windows[index]
                        .tabs
                        .get(self.desktop.windows[index].active)
                    && tab.zoomed.is_none()
                    && let Some(prev) = tab.root.focus_previous(&current)
                {
                    self.focus_pane(window_id, prev);
                }
            }
            Action::PaneResize { direction } => {
                if let Some(current) = self.active(index)
                    && let Some(tab) = self.desktop.windows[index].active_tab_mut()
                    && tab.zoomed.is_none()
                {
                    tab.root.resize(&current, direction, RESIZE_STEP);
                }
            }
            Action::PaneBalance => {
                if let Some(tab) = self.desktop.windows[index].active_tab_mut() {
                    tab.root.balance();
                }
            }
            Action::PaneMove { direction } => {
                if let Some(current) = self.active(index)
                    && let Some(tab) = self.desktop.windows[index].active_tab_mut()
                    && tab.zoomed.is_none()
                {
                    tab.root.move_direction(&current, direction);
                }
            }
            Action::PaneMoveToNewTab => {
                if let Some(current) = self.active(index) {
                    if self.desktop.windows[index].move_pane_to_new_tab(&current) {
                        self.focused.insert(window_id, current);
                    } else {
                        self.notice =
                            Some(("Cannot move the only pane in a tab.".into(), Instant::now()));
                    }
                }
            }
            Action::PaneZoom => {
                if let Some(current) = self.active(index)
                    && let Some(tab) = self.desktop.windows[index].active_tab_mut()
                {
                    tab.toggle_zoom(&current);
                }
            }
            Action::PaneGoTo { index: Some(num) } => {
                if let Some(tab) = self.desktop.windows[index].active_tab_mut()
                    && let Some(target) = tab.root.go_to(num)
                {
                    tab.zoomed = None;
                    self.focus_pane(window_id, target);
                }
            }
            Action::PaneGoTo { index: None } => {
                let count = self.desktop.windows[index]
                    .tabs
                    .get(self.desktop.windows[index].active)
                    .map_or(0, |t| t.root.count());
                if count > 1 {
                    if let Some(tab) = self.desktop.windows[index].active_tab_mut() {
                        tab.zoomed = None;
                    }
                    self.pane_overlay = if self.pane_overlay == Some(window_id) {
                        None
                    } else {
                        Some(window_id)
                    };
                }
            }
            Action::PaneClose { kill: false } => {
                if let Some(session) = self.active(index) {
                    self.desktop.windows[index].detach(&session);
                    self.terminals.remove(&session);
                }
            }
            Action::PaneClose { kill: true } => {
                if let Some(session) = self.active(index) {
                    self.popup = Some(Popup::End {
                        session,
                        window: index,
                    });
                }
            }
            Action::PaneSendKey { key } => {
                if let Some(session) = self.active(index)
                    && let Some(terminal) = self.terminals.get_mut(&session)
                {
                    match encode_key_spec(&key) {
                        Ok(bytes) => terminal.send_raw(bytes),
                        Err(error) => {
                            self.notice = Some((error.to_string(), Instant::now()));
                        }
                    }
                }
            }
            Action::PaneReconnect => {
                if let Some(session) = self.active(index) {
                    self.connect(ctx, session, Launch::Attach);
                }
            }
            Action::PaneHistory => {
                if let Some(session) = self.active(index)
                    && let Some(attachment) =
                        self.terminals.get(&session).and_then(Terminal::attachment)
                {
                    let lines = self.config.terminal.scrollback_lines;
                    if lines == 0 {
                        self.notice =
                            Some(("Scrollback is disabled in Settings.".into(), Instant::now()));
                        return;
                    }
                    let connection = self.connection(session.host.as_deref());
                    let job = ReadJob {
                        id: self.next_job(),
                        window_id,
                        attachment,
                    };
                    self.popup = Some(Popup::History {
                        job,
                        text: None,
                        headline: session.name.clone(),
                    });
                    self.spawn(ctx, async move {
                        let result = connection.history(attachment.target(), lines).await;
                        ResultEvent::History(job, result)
                    });
                }
            }
            Action::FindOpen => {
                let prev = self.find.as_ref().filter(|f| f.window_id == window_id);
                self.find = Some(FindState {
                    window_id,
                    query: prev.map(|f| f.query.clone()).unwrap_or_default(),
                    case_sensitive: prev.is_some_and(|f| f.case_sensitive),
                    regex: prev.is_some_and(|f| f.regex),
                    current: 0,
                    focus: true,
                    last_dispatched: None,
                    job: 0,
                    results: None,
                    error: None,
                    pending_scroll: false,
                });
            }
            Action::ConfigReload => self.reload_config_now(ctx),
            Action::SidebarToggle => {
                let win = &mut self.desktop.windows[index];
                win.sidebar_visible = !win.sidebar_visible;
            }
            Action::SettingsOpen => {
                let fullscreen = ctx.input(|input| input.viewport().fullscreen == Some(true));
                let in_terminal = fullscreen
                    || self
                        .settings_view
                        .as_ref()
                        .is_some_and(|view| view.in_terminal && view.window_id == window_id);
                if let Some(view) = &self.settings_view
                    && view.in_terminal
                    && view.window_id != window_id
                {
                    ctx.request_repaint_of(window_viewport(view.window_id));
                }
                self.settings_view = Some(SettingsView {
                    window_id,
                    in_terminal,
                });
            }
            Action::WindowFullscreen => {
                let fullscreen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!fullscreen));
            }
            Action::WindowClose => ctx.send_viewport_cmd(ViewportCommand::Close),
            Action::ClipboardCopy => {
                if let Some(session) = self.active(index)
                    && let Some(terminal) = self.terminals.get(&session)
                {
                    terminal.trigger_copy(ui);
                }
            }
            Action::ClipboardPaste => {
                if let Some(session) = self.active(index)
                    && let Some(terminal) = self.terminals.get_mut(&session)
                {
                    terminal.trigger_paste(ui);
                }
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
        self.dispatcher.clear_pending();
        ctx.request_repaint();
        ctx.request_repaint_of(ViewportId::ROOT);
    }
}
