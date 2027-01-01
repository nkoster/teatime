//! Desktop dialogs and asynchronous results for session management, History and Find.

use std::{env, io, time::Instant};

use eframe::egui::{
    self, Align, Align2, CornerRadius, FontId, Key, Layout, RichText, Sense, ViewportId, pos2, vec2,
};
use teatime_protocol::Message;

use super::{
    App, Popup, ResultEvent,
    layout::Session,
    terminal::Launch,
    theme::{
        RADIUS_MD, UI_TEXT_SIZE, destructive_button, modal_shell, primary_button, secondary_button,
    },
    window_viewport,
};
use crate::{
    client::{Client, SessionListing},
    list::{display_title, format_age, truncate_display},
};

impl App {
    pub(super) fn next_job(&mut self) -> u64 {
        self.job = self.job.wrapping_add(1);
        self.job
    }

    pub(super) fn spawn(
        &self,
        ctx: &egui::Context,
        future: impl std::future::Future<Output = ResultEvent> + Send + 'static,
    ) {
        let ctx = ctx.clone();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let event = future.await;
            if events.send(event).await.is_ok() {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
        });
    }

    pub(super) fn poll_results(&mut self) {
        while let Ok(message) = self.inbox.try_recv() {
            match message {
                ResultEvent::Sessions(job, result) if self.job == job => {
                    if let Some(Popup::Sessions { entries, error, .. }) = &mut self.popup {
                        match result {
                            Ok(list) => *entries = Some(list),
                            Err(fault) => *error = Some(fault.to_string()),
                        }
                    }
                }
                ResultEvent::History(job, result)
                    if job.is_current(self.active_attachment(job.window_id)) =>
                {
                    if let Some(Popup::History {
                        job: pending, text, ..
                    }) = &mut self.popup
                        && *pending == job
                    {
                        *text = Some(match result {
                            Ok(history) if history.is_empty() => {
                                "There is no retained output above the visible screen.".into()
                            }
                            Ok(history) => history,
                            Err(error) => error.to_string(),
                        });
                    }
                }
                ResultEvent::Search(job, result)
                    if job.is_current(self.active_attachment(job.window_id)) =>
                {
                    if let Some(find) = &mut self.find
                        && find.job == job.id
                        && find.last_dispatched.is_some()
                    {
                        match result {
                            Ok(res) => {
                                find.results = Some(res);
                                find.error = None;
                                find.current = 0;
                                find.pending_scroll = true;
                            }
                            Err(error) => {
                                find.results = None;
                                find.error = Some(error.to_string());
                            }
                        }
                    }
                }
                ResultEvent::End(job, Err(error)) if self.job == job => {
                    self.notice = Some((error.to_string(), Instant::now()));
                }
                ResultEvent::Rename(job, old, new_name, result) if self.job == job => {
                    match result {
                        Ok(()) => {
                            let next = Session {
                                name: new_name.to_string(),
                                host: old.host.clone(),
                            };
                            self.rename_local_session(&old, next);
                        }
                        Err(error) => {
                            self.notice = Some((error.to_string(), Instant::now()));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn show_popup(&mut self, ctx: &egui::Context) {
        if let Some(Popup::History { job, .. }) = &self.popup
            && !job.is_current(self.active_attachment(job.window_id))
        {
            self.popup = None;
        }
        let mut cancel_popup = false;
        let mut chosen = None;
        let mut end = None;
        let mut rename = None;
        let mut rename_session = None;
        let chrome = self.chrome;
        match &mut self.popup {
            Some(Popup::Sessions {
                window,
                host,
                entries,
                error,
            }) => {
                let subtitle = host
                    .as_deref()
                    .map(|h| format!("Server · {h}"))
                    .unwrap_or_else(|| "Local server sessions".to_owned());
                let outcome = modal_shell(
                    ctx,
                    "attach-session",
                    chrome,
                    "Attach to a session",
                    Some(&subtitle),
                    520.0,
                    |ui| {
                        let local_home = host.is_none().then(|| env::var("HOME").ok()).flatten();
                        egui::ScrollArea::vertical().max_height(320.0).show(
                            ui,
                            |ui| match entries {
                                Some(entries) if entries.is_empty() => {
                                    ui.add_space(12.0);
                                    ui.label(
                                        RichText::new("No active sessions on this server.")
                                            .color(chrome.text_muted),
                                    );
                                    ui.add_space(12.0);
                                }
                                Some(SessionListing::Detailed(entries)) => {
                                    for session in entries {
                                        let candidate = Session {
                                            name: session.name.to_string(),
                                            host: host.clone(),
                                        };
                                        let already_open = self.terminals.contains_key(&candidate);
                                        let desired = vec2(ui.available_width(), 48.0);
                                        let (rect, response) =
                                            ui.allocate_exact_size(desired, Sense::click());
                                        if response.hovered() {
                                            ui.painter().rect_filled(
                                                rect,
                                                CornerRadius::same(RADIUS_MD),
                                                chrome.surface_hover,
                                            );
                                        }
                                        let dot_color = if already_open {
                                            chrome.status_ok
                                        } else if session.attachments > 0 {
                                            chrome.accent
                                        } else {
                                            chrome.text_faint
                                        };
                                        let top_y = rect.top() + 15.0;
                                        let bottom_y = rect.bottom() - 13.0;
                                        ui.painter().circle_filled(
                                            pos2(rect.left() + 12.0, top_y),
                                            3.5,
                                            dot_color,
                                        );
                                        ui.painter().text(
                                            pos2(rect.left() + 24.0, top_y),
                                            Align2::LEFT_CENTER,
                                            &candidate.name,
                                            FontId::proportional(UI_TEXT_SIZE),
                                            chrome.text,
                                        );
                                        let state = if already_open {
                                            "Open"
                                        } else if session.attachments > 0 {
                                            "Attached"
                                        } else {
                                            "Detached"
                                        };
                                        let panes = if session.panes == 1 {
                                            "1 pane".to_owned()
                                        } else {
                                            format!("{} panes", session.panes)
                                        };
                                        let summary = format!(
                                            "{state}  ·  {panes}  ·  {}",
                                            format_age(session.age_secs)
                                        );
                                        ui.painter().text(
                                            pos2(rect.right() - 10.0, top_y),
                                            Align2::RIGHT_CENTER,
                                            summary,
                                            FontId::proportional(12.5),
                                            chrome.text_muted,
                                        );
                                        let detail = truncate_display(
                                            &display_title(
                                                &session.title,
                                                &session.cwd,
                                                local_home.as_deref(),
                                            ),
                                            46,
                                        );
                                        ui.painter().text(
                                            pos2(rect.left() + 24.0, bottom_y),
                                            Align2::LEFT_CENTER,
                                            detail,
                                            FontId::proportional(12.0),
                                            chrome.text_muted,
                                        );
                                        ui.painter().text(
                                            pos2(rect.right() - 10.0, bottom_y),
                                            Align2::RIGHT_CENTER,
                                            format!("PID {}", session.pid),
                                            FontId::proportional(12.0),
                                            chrome.text_faint,
                                        );
                                        if response
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            chosen = Some((*window, candidate));
                                        }
                                    }
                                }
                                Some(SessionListing::Legacy(entries)) => {
                                    for session in entries {
                                        let candidate = Session {
                                            name: session.name.to_string(),
                                            host: host.clone(),
                                        };
                                        let already_open = self.terminals.contains_key(&candidate);
                                        let desired = vec2(ui.available_width(), 36.0);
                                        let (rect, response) =
                                            ui.allocate_exact_size(desired, Sense::click());
                                        if response.hovered() {
                                            ui.painter().rect_filled(
                                                rect,
                                                CornerRadius::same(RADIUS_MD),
                                                chrome.surface_hover,
                                            );
                                        }
                                        ui.painter().circle_filled(
                                            pos2(rect.left() + 12.0, rect.center().y),
                                            3.5,
                                            if already_open {
                                                chrome.status_ok
                                            } else {
                                                chrome.text_faint
                                            },
                                        );
                                        ui.painter().text(
                                            pos2(rect.left() + 24.0, rect.center().y),
                                            Align2::LEFT_CENTER,
                                            &candidate.name,
                                            FontId::proportional(UI_TEXT_SIZE),
                                            chrome.text,
                                        );
                                        let meta = if already_open {
                                            format!("PID {}  ·  Open", session.pid)
                                        } else {
                                            format!("PID {}", session.pid)
                                        };
                                        ui.painter().text(
                                            pos2(rect.right() - 10.0, rect.center().y),
                                            Align2::RIGHT_CENTER,
                                            meta,
                                            FontId::proportional(13.0),
                                            chrome.text_muted,
                                        );
                                        if response
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            chosen = Some((*window, candidate));
                                        }
                                    }
                                }
                                None => {
                                    ui.add_space(12.0);
                                    let msg = error.as_deref().unwrap_or("Loading sessions…");
                                    let color = if error.is_some() {
                                        chrome.status_danger
                                    } else {
                                        chrome.text_muted
                                    };
                                    ui.label(RichText::new(msg).color(color));
                                    ui.add_space(12.0);
                                }
                            },
                        );
                        ui.add_space(14.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(secondary_button(chrome, "Cancel").min_size(vec2(82.0, 30.0)))
                                .clicked()
                            {
                                cancel_popup = true;
                            }
                        });
                    },
                );
                cancel_popup |= outcome.dismissed;
            }
            Some(Popup::History { text, headline, .. }) => {
                let contents = text.as_deref().unwrap_or("Reading retained output…");
                let subtitle = format!("Session · {headline}");
                let mut copy_clicked = false;
                let outcome = modal_shell(
                    ctx,
                    "terminal-history",
                    chrome,
                    "Terminal history",
                    Some(&subtitle),
                    680.0,
                    |ui| {
                        chrome.input_frame().show(ui, |ui| {
                            egui::ScrollArea::both().max_height(380.0).show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.label(
                                    RichText::new(contents)
                                        .monospace()
                                        .size(12.0)
                                        .color(chrome.text),
                                );
                            });
                        });
                        ui.add_space(14.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    primary_button(chrome, "Copy history")
                                        .min_size(vec2(110.0, 30.0)),
                                )
                                .clicked()
                            {
                                copy_clicked = true;
                            }
                            if ui
                                .add(secondary_button(chrome, "Close").min_size(vec2(82.0, 30.0)))
                                .clicked()
                            {
                                cancel_popup = true;
                            }
                        });
                    },
                );
                if copy_clicked {
                    ctx.copy_text(contents.into());
                }
                cancel_popup |= outcome.dismissed;
            }
            Some(Popup::End { session, window }) => {
                let subtitle = format!(
                    "This terminates the running shell process in \"{}\".",
                    session.name
                );
                let submitted = ctx.input(|i| i.key_pressed(Key::Enter));
                let outcome = modal_shell(
                    ctx,
                    "end-session",
                    chrome,
                    "End terminal session?",
                    Some(&subtitle),
                    400.0,
                    |ui| {
                        ui.label(
                            RichText::new(
                                "To keep the shell running in the background, use Detach pane instead.",
                            )
                            .color(chrome.text_muted),
                        );
                        ui.add_space(16.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    destructive_button(chrome, "End session")
                                        .min_size(vec2(108.0, 30.0)),
                                )
                                .clicked()
                                || submitted
                            {
                                end = Some((session.clone(), *window));
                            }
                            if ui
                                .add(secondary_button(chrome, "Cancel").min_size(vec2(82.0, 30.0)))
                                .clicked()
                            {
                                cancel_popup = true;
                            }
                        });
                    },
                );
                cancel_popup |= outcome.dismissed;
            }
            Some(Popup::RenameTab {
                window,
                draft,
                focus,
            }) => {
                let submitted = ctx.input(|i| i.key_pressed(Key::Enter));
                let outcome = modal_shell(
                    ctx,
                    "rename-tab",
                    chrome,
                    "Rename tab",
                    Some("Leave empty to restore the automatic session title."),
                    380.0,
                    |ui| {
                        let edit = ui.add(
                            egui::TextEdit::singleline(draft)
                                .hint_text("Tab title…")
                                .desired_width(ui.available_width()),
                        );
                        if *focus {
                            edit.request_focus();
                            *focus = false;
                        }
                        ui.add_space(16.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(primary_button(chrome, "Save").min_size(vec2(82.0, 30.0)))
                                .clicked()
                                || submitted
                            {
                                rename = Some((*window, draft.clone()));
                            }
                            if ui
                                .add(secondary_button(chrome, "Cancel").min_size(vec2(82.0, 30.0)))
                                .clicked()
                            {
                                cancel_popup = true;
                            }
                        });
                    },
                );
                cancel_popup |= outcome.dismissed;
            }
            Some(Popup::RenameSession {
                session,
                draft,
                error,
                focus,
            }) => {
                let submitted = ctx.input(|i| i.key_pressed(Key::Enter));
                let subtitle = format!("Current session: {}", session.name);
                let mut submit = false;
                let outcome = modal_shell(
                    ctx,
                    "rename-session",
                    chrome,
                    "Rename session",
                    Some(&subtitle),
                    400.0,
                    |ui| {
                        let edit = ui.add(
                            egui::TextEdit::singleline(draft)
                                .hint_text("Session name (letters, digits, . _ -)…")
                                .desired_width(ui.available_width()),
                        );
                        if edit.changed() {
                            *error = None;
                        }
                        if *focus {
                            edit.request_focus();
                            *focus = false;
                        }
                        if let Some(msg) = error.as_deref() {
                            ui.add_space(6.0);
                            ui.label(RichText::new(msg).size(12.0).color(chrome.status_danger));
                        }
                        ui.add_space(16.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(primary_button(chrome, "Rename").min_size(vec2(82.0, 30.0)))
                                .clicked()
                                || submitted
                            {
                                submit = true;
                            }
                            if ui
                                .add(secondary_button(chrome, "Cancel").min_size(vec2(82.0, 30.0)))
                                .clicked()
                            {
                                cancel_popup = true;
                            }
                        });
                    },
                );
                if submit {
                    match draft.trim().parse::<teatime_protocol::Name>() {
                        Ok(new_name) => {
                            rename_session = Some((session.clone(), new_name));
                        }
                        Err(err) => {
                            *error = Some(err.to_string());
                        }
                    }
                }
                cancel_popup |= outcome.dismissed;
            }
            None => {}
        }
        if cancel_popup
            || chosen.is_some()
            || end.is_some()
            || rename.is_some()
            || rename_session.is_some()
        {
            self.popup = None;
        }
        if let Some((session, new_name)) = rename_session {
            self.request_session_rename(ctx, session, new_name);
        }
        if let Some((window_idx, title)) = rename
            && let Some(window) = self.desktop.windows.get_mut(window_idx)
        {
            window.rename_active_tab(Some(title));
        }
        if let Some((index, session)) = chosen {
            if self.terminals.contains_key(&session) {
                self.notice = Some((
                    "This session already has a view in Teatime.".into(),
                    Instant::now(),
                ));
            } else if self.room_for_pane()
                && let Some(window) = self.desktop.windows.get_mut(index)
            {
                window.add(session.clone());
                self.connect(ctx, session, Launch::Attach);
            }
        }
        if let Some((session, index)) = end {
            let connection = self.connection(session.host.as_deref());
            let job = self.next_job();
            if let Some(window) = self.desktop.windows.get_mut(index) {
                window.detach(&session);
                self.terminals.remove(&session);
                ctx.request_repaint_of(window_viewport(window.id));
            }
            self.spawn(ctx, async move {
                let result = async {
                    connection.prepare().await?;
                    match Client::request(&connection.target, Message::Kill(session.name.parse()?))
                        .await?
                    {
                        Message::Ok => Ok(()),
                        _ => Err(io::Error::other("unexpected kill response")),
                    }
                }
                .await;
                ResultEvent::End(job, result)
            });
        }
    }
}
