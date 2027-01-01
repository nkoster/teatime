//! Attach terminal views, track the focused session and clean up exited panes and windows.

use std::{collections::BTreeMap, io, time::Instant};

use eframe::egui::{self, ViewportCommand, ViewportId};
use teatime_protocol::{ANSI_DISPLAY, MAX_SESSIONS, Message, Name, PaneTarget, SESSION_RENAME};

use super::{
    App, Popup, ResultEvent,
    layout::{self, Desktop, Session, Window},
    terminal::{Attachment, Connection, Launch, Status, Terminal},
    window_viewport,
};
use crate::client::{Client, IO_TIMEOUT, Target};

impl App {
    pub(super) fn connection(&self, host: Option<&str>) -> Connection {
        let target = match host {
            Some(host) => Target::remote(host),
            None => Target::Local(self.socket.clone()),
        };
        Connection {
            target,
            local_state: self.paths.state.clone(),
            auto_start: self.config.server.auto_start,
            scrollback_lines: self.config.terminal.scrollback_lines,
        }
    }

    pub(super) fn connect(&mut self, ctx: &egui::Context, session: Session, launch: Launch) {
        let connection = self.connection(session.host.as_deref());
        let viewport = self
            .desktop
            .windows
            .iter()
            .find(|window| window.tabs.iter().any(|tab| tab.root.contains(&session)))
            .map_or(ViewportId::ROOT, |window| window_viewport(window.id));
        self.terminals.remove(&session);
        self.terminals.insert(
            session.clone(),
            Terminal::spawn(
                self.runtime.handle(),
                ctx,
                viewport,
                &session,
                connection,
                launch,
            ),
        );
    }

    pub(super) fn new_terminal(
        &mut self,
        ctx: &egui::Context,
        session: Session,
        source: Option<&Session>,
    ) {
        let source = source
            .filter(|source| source.host == session.host)
            .and_then(|source| {
                self.terminals
                    .get(source)
                    .and_then(Terminal::pane_id)
                    .map(PaneTarget::Pane)
                    .or_else(|| source.name.parse().ok().map(PaneTarget::Session))
            });
        self.connect(ctx, session, Launch::NewAuto { source });
    }

    pub(super) fn rename_local_session(&mut self, old: &Session, new: Session) {
        if old == &new {
            return;
        }
        self.desktop.rename_session(old, &new);
        if let Some(terminal) = self.terminals.remove(old) {
            self.terminals.insert(new.clone(), terminal);
        }
        for focused in self.focused.values_mut() {
            if focused == old {
                *focused = new.clone();
            }
        }
        match &mut self.popup {
            Some(Popup::End { session, .. } | Popup::RenameSession { session, .. })
                if session == old =>
            {
                *session = new;
            }
            _ => {}
        }
    }

    pub(super) fn sync_resolved_sessions(&mut self) {
        let resolved: Vec<(Session, String)> = self
            .terminals
            .iter()
            .filter_map(|(session, terminal)| {
                let actual = terminal.resolved_name()?;
                (actual != session.name).then(|| (session.clone(), actual))
            })
            .collect();
        for (old, actual) in resolved {
            if !self.terminals.contains_key(&old) {
                continue;
            }
            let target = Session {
                name: actual,
                host: old.host.clone(),
            };
            if self.terminals.contains_key(&target) {
                let scratch = self.desktop.next_shell_session(target.host.clone());
                self.rename_local_session(&target, scratch);
            }
            self.rename_local_session(&old, target);
        }
    }

    pub(super) fn request_session_rename(
        &mut self,
        ctx: &egui::Context,
        session: Session,
        new_name: Name,
    ) {
        let connection = self.connection(session.host.as_deref());
        let job = self.next_job();
        self.spawn(ctx, async move {
            let result = async {
                connection.prepare().await?;
                let old: Name = session.name.parse()?;
                let mut client = Client::connect_with_timeout(
                    &connection.target,
                    ANSI_DISPLAY | SESSION_RENAME,
                    IO_TIMEOUT,
                )
                .await?;
                client
                    .send(Message::RenameSession {
                        old,
                        new: new_name.clone(),
                    })
                    .await?;
                match client.receive().await? {
                    Message::Ok => Ok(()),
                    _ => Err(io::Error::other("unexpected rename response")),
                }
            }
            .await;
            ResultEvent::Rename(job, session, new_name, result)
        });
    }

    pub(super) fn active(&self, index: usize) -> Option<Session> {
        let window = &self.desktop.windows[index];
        let tab = window.tabs.get(window.active)?;
        if let Some(zoomed) = &tab.zoomed
            && tab.root.contains(zoomed)
        {
            return Some(zoomed.clone());
        }
        Some(
            self.focused
                .get(&window.id)
                .filter(|session| tab.root.contains(session))
                .unwrap_or_else(|| tab.root.first())
                .clone(),
        )
    }

    pub(super) fn active_attachment(&self, window_id: u64) -> Option<Attachment> {
        let index = self
            .desktop
            .windows
            .iter()
            .position(|w| w.id == window_id)?;
        self.terminals.get(&self.active(index)?)?.attachment()
    }

    pub(super) fn reap_exited_terminals(&mut self, ctx: &egui::Context) -> bool {
        let exited: Vec<(Session, i32)> = self
            .terminals
            .iter()
            .filter_map(|(session, terminal)| match terminal.status() {
                Status::Exited(code) => Some((session.clone(), code)),
                _ => None,
            })
            .collect();
        if exited.is_empty() {
            return false;
        }
        self.restoring_layout = false;
        for (session, _) in &exited {
            self.terminals.remove(session);
            if matches!(&self.popup, Some(Popup::End { session: target, .. }) if target == session)
            {
                self.popup = None;
            }
        }
        let outcome = reap_exited_from_desktop(&mut self.desktop, &mut self.focused, &exited);
        for win_id in &outcome.closed_windows {
            self.forget_window_ui(*win_id);
            ctx.request_repaint_of(ViewportId::ROOT);
        }
        for win_id in &outcome.affected_windows {
            if let Some(win_idx) = self.desktop.windows.iter().position(|w| w.id == *win_id) {
                if self.desktop.windows[win_idx].tabs.is_empty() {
                    if self.pane_overlay == Some(*win_id) {
                        self.pane_overlay = None;
                    }
                    if self.find.as_ref().is_some_and(|f| f.window_id == *win_id) {
                        self.find = None;
                    }
                } else {
                    if self.pane_overlay == Some(*win_id)
                        && self.desktop.windows[win_idx]
                            .tabs
                            .get(self.desktop.windows[win_idx].active)
                            .is_none_or(|t| t.root.count() <= 1)
                    {
                        self.pane_overlay = None;
                    }
                    if let Some(next) = self.active(win_idx)
                        && let Some(terminal) = self.terminals.get_mut(&next)
                    {
                        terminal.request_focus();
                    }
                }
                ctx.request_repaint_of(window_viewport(*win_id));
            }
        }
        if outcome.close_root {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
            return true;
        }
        if let Some(code) = outcome.last_nonzero
            && self.config.terminal.notify_on_exit
        {
            self.notice = Some((format!("Shell exited ({code})."), Instant::now()));
        }
        false
    }

    pub(super) fn close_window(&mut self, index: usize) {
        let window = self.desktop.windows.remove(index);
        self.focused.remove(&window.id);
        self.forget_window_ui(window.id);
        for tab in &window.tabs {
            let mut leaves = Vec::new();
            tab.root.collect(&mut leaves);
            for session in leaves {
                self.terminals.remove(session);
            }
        }
        self.popup = None;
        self.job = self.job.wrapping_add(1);
    }

    fn forget_window_ui(&mut self, window_id: u64) {
        self.pane_drags.remove(&window_id);
        self.launch_focus.remove(&window_id);
        self.window_titles.remove(&window_id);
        if self.pane_overlay == Some(window_id) {
            self.pane_overlay = None;
        }
        if self.find.as_ref().is_some_and(|f| f.window_id == window_id) {
            self.find = None;
        }
        if let Some(view) = &mut self.settings_view
            && view.window_id == window_id
        {
            if view.in_terminal {
                self.settings_view = None;
            } else {
                view.window_id = 0;
            }
        }
    }

    pub(super) fn focus_pane(&mut self, window_id: u64, session: Session) {
        if let Some(terminal) = self.terminals.get_mut(&session) {
            terminal.request_focus();
        }
        self.focused.insert(window_id, session);
    }

    pub(super) fn open_window(
        &mut self,
        ctx: &egui::Context,
        source: Option<&Session>,
    ) -> Result<u64, &'static str> {
        if self.desktop.windows.len() >= layout::MAX_WINDOWS {
            return Err("the graphical Teatime has reached its window limit");
        }
        let Some(id) = (1..=layout::MAX_WINDOWS as u64)
            .find(|id| self.desktop.windows.iter().all(|window| window.id != *id))
        else {
            return Err("the graphical Teatime has reached its window limit");
        };
        if !self.room_for_pane() {
            return Err("the graphical Teatime has reached its terminal view limit");
        }
        let mut window = Window::new(id);
        let session = self.desktop.next_shell_session(None);
        window.add(session.clone());
        self.desktop.windows.push(window);
        self.new_terminal(ctx, session, source);
        ctx.request_repaint_of(ViewportId::ROOT);
        Ok(id)
    }

    pub(super) fn room_for_pane(&mut self) -> bool {
        if self.desktop.sessions().len() < MAX_SESSIONS {
            true
        } else {
            self.notice = Some((
                format!("The desktop already has {MAX_SESSIONS} terminal views."),
                Instant::now(),
            ));
            false
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum RestoreOutcome {
    Pending,
    Keep,
    Replace,
}

pub(super) fn restore_outcome(statuses: impl Iterator<Item = Status>) -> RestoreOutcome {
    let mut outcome = RestoreOutcome::Keep;
    for status in statuses {
        match status {
            Status::Connecting => outcome = RestoreOutcome::Pending,
            Status::Failed {
                missing_on_attach: true,
                ..
            } => {
                if outcome != RestoreOutcome::Pending {
                    outcome = RestoreOutcome::Replace;
                }
            }
            _ => return RestoreOutcome::Keep,
        }
    }
    outcome
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ExitedReapOutcome {
    closed_windows: Vec<u64>,
    affected_windows: Vec<u64>,
    close_root: bool,
    last_nonzero: Option<i32>,
}

fn reap_exited_from_desktop(
    desktop: &mut Desktop,
    focused: &mut BTreeMap<u64, Session>,
    exited: &[(Session, i32)],
) -> ExitedReapOutcome {
    let mut outcome = ExitedReapOutcome::default();
    for (session, code) in exited {
        focused.retain(|_, active| active != session);
        let Some(win_idx) = desktop
            .windows
            .iter_mut()
            .position(|window| window.remove_session(session))
        else {
            continue;
        };
        let win_id = desktop.windows[win_idx].id;
        if desktop.windows[win_idx].tabs.is_empty() && win_idx > 0 {
            desktop.windows.remove(win_idx);
            focused.remove(&win_id);
            outcome.affected_windows.retain(|id| *id != win_id);
            outcome.closed_windows.push(win_id);
        } else {
            if !outcome.affected_windows.contains(&win_id) {
                outcome.affected_windows.push(win_id);
            }
            if !desktop.windows[win_idx].tabs.is_empty() && *code != 0 {
                outcome.last_nonzero = Some(*code);
            }
        }
    }
    if desktop.windows.len() == 1 && desktop.windows[0].tabs.is_empty() {
        outcome.close_root = true;
        outcome.last_nonzero = None;
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::layout::{Axis, Pane};

    #[test]
    fn startup_replaces_layout_only_when_every_session_is_missing() {
        let missing = Status::Failed {
            message: "session no longer exists".into(),
            missing_on_attach: true,
        };
        let offline = Status::Failed {
            message: "could not connect to daemon".into(),
            missing_on_attach: false,
        };

        assert_eq!(
            restore_outcome([missing.clone(), missing.clone()].into_iter()),
            RestoreOutcome::Replace
        );
        assert_eq!(
            restore_outcome([Status::Connecting, missing.clone()].into_iter()),
            RestoreOutcome::Pending
        );
        assert_eq!(
            restore_outcome([missing.clone(), Status::Attached].into_iter()),
            RestoreOutcome::Keep
        );
        assert_eq!(
            restore_outcome([missing.clone(), offline].into_iter()),
            RestoreOutcome::Keep
        );
        assert_eq!(
            restore_outcome([missing, Status::Exited(0)].into_iter()),
            RestoreOutcome::Keep
        );
        assert_eq!(restore_outcome(std::iter::empty()), RestoreOutcome::Keep);
    }

    #[test]
    fn reap_exited_closes_panes_tabs_child_windows_and_last_root_window() {
        let sess = |name: &str| Session {
            name: name.into(),
            host: None,
        };
        let a = sess("a");
        let b = sess("b");
        let c = sess("c");
        let d = sess("d");

        let mut desktop = Desktop::default();
        desktop.windows[0].add(a.clone());
        assert!(
            desktop.windows[0].tabs[0]
                .root
                .split(&a, b.clone(), Axis::Horizontal)
        );
        desktop.windows[0].add(c.clone());
        let mut child = Window::new(1);
        child.add(d.clone());
        let child_id = child.id;
        desktop.windows.push(child);

        let mut focused = BTreeMap::new();
        focused.insert(0, b.clone());
        focused.insert(child_id, d.clone());

        // Exited split pane in background tab removes only that pane and reports non-zero exit.
        let out = reap_exited_from_desktop(&mut desktop, &mut focused, &[(b.clone(), 1)]);
        assert!(!out.close_root);
        assert_eq!(out.affected_windows, vec![0]);
        assert_eq!(out.last_nonzero, Some(1));
        assert!(!focused.contains_key(&0));
        assert!(matches!(&desktop.windows[0].tabs[0].root, Pane::Terminal(s) if s == &a));
        assert_eq!(desktop.windows[0].active, 1);

        // Exited active tab in root window closes that tab and keeps the remaining tab `a`.
        let out = reap_exited_from_desktop(&mut desktop, &mut focused, &[(c.clone(), 0)]);
        assert!(!out.close_root);
        assert_eq!(out.last_nonzero, None);
        assert_eq!(desktop.windows[0].tabs.len(), 1);
        assert_eq!(desktop.windows[0].active, 0);

        // Exited last pane in child window closes the child window without closing root.
        let out = reap_exited_from_desktop(&mut desktop, &mut focused, &[(d.clone(), 0)]);
        assert!(!out.close_root);
        assert_eq!(out.closed_windows, vec![child_id]);
        assert_eq!(desktop.windows.len(), 1);
        assert!(!focused.contains_key(&child_id));

        // Exited last pane in the only remaining (root) window closes the root window.
        let out = reap_exited_from_desktop(&mut desktop, &mut focused, &[(a.clone(), 0)]);
        assert!(out.close_root);
        assert!(desktop.windows[0].tabs.is_empty());
        assert_eq!(out.last_nonzero, None);
    }

    #[test]
    fn reap_exited_in_root_window_does_not_close_other_open_child_windows() {
        let a = Session {
            name: "a".into(),
            host: None,
        };
        let b = Session {
            name: "b".into(),
            host: None,
        };
        let mut desktop = Desktop::default();
        desktop.windows[0].add(a.clone());
        let mut child = Window::new(1);
        child.add(b.clone());
        let child_id = child.id;
        desktop.windows.push(child);
        let mut focused = BTreeMap::new();

        // Root window becomes empty while child window is still open -> do not close app.
        let out = reap_exited_from_desktop(&mut desktop, &mut focused, &[(a, 0)]);
        assert!(!out.close_root);
        assert!(desktop.windows[0].tabs.is_empty());
        assert_eq!(desktop.windows.len(), 2);

        // Once the child window's last shell also exits, root closes cleanly.
        let out = reap_exited_from_desktop(&mut desktop, &mut focused, &[(b, 130)]);
        assert!(out.close_root);
        assert_eq!(out.closed_windows, vec![child_id]);
        assert_eq!(desktop.windows.len(), 1);
    }
}
