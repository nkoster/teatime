//! Daemon queries and the attachment and scrollback workers for one terminal.

use std::{io, path::PathBuf, sync::Arc};

use eframe::egui;
use teatime_protocol::{
    ALTERNATE_SCREEN, ANSI_DISPLAY, ATTACH_CAPABILITIES, AUTO_SESSION_NAME, EXTENDED_SGR,
    ErrorCode, HISTORY_STREAM, KEYBOARD_MODES, MAX_INPUT, MAX_SCROLLBACK_SLICE, MAX_SESSIONS,
    MULTI_ATTACH, Message, Name, PaneTarget, SCROLLBACK, SCROLLBACK_PAGE, SCROLLBACK_WRAPS,
    SEARCH_CASE_SENSITIVE, SEARCH_REGEX, ScrollbackPage, Size, TERMINAL_META, WORKING_DIRECTORY,
    invalid,
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
    time::{Instant, timeout_at},
};

use super::{
    Display, INPUT_QUEUE, Projection, ScrollRequest, ScrollViewport, ScrollbackCache,
    ServerSearchResults, Status, Terminal, Updates,
};
use crate::{
    client::{
        self, AttachTarget, Client, IO_TIMEOUT, Reconnect, Snapshot, Target, require_response,
    },
    gui::layout::Session,
};

#[derive(Clone)]
pub struct Connection {
    pub target: Target,
    pub local_state: PathBuf,
    pub auto_start: bool,
    pub scrollback_lines: u32,
}

pub enum Launch {
    Attach,
    #[cfg(test)]
    New {
        source: Option<PaneTarget>,
    },
    NewAuto {
        source: Option<PaneTarget>,
    },
}

impl Connection {
    pub async fn prepare(&self) -> io::Result<()> {
        if let Target::Local(path) = &self.target {
            client::start_local_configured(
                path,
                &self.local_state,
                self.auto_start,
                IO_TIMEOUT,
                Some(self.scrollback_lines),
            )
            .await?;
        }
        Ok(())
    }

    pub async fn history(&self, target: PaneTarget, lines: u32) -> io::Result<String> {
        let client = Client::connect_negotiated(
            &self.target,
            ANSI_DISPLAY,
            SCROLLBACK | HISTORY_STREAM | EXTENDED_SGR,
            IO_TIMEOUT,
        )
        .await?;
        if client.supports(SCROLLBACK) {
            let limit = u16::try_from(lines.min(u32::from(MAX_SCROLLBACK_SLICE))).unwrap_or(1);
            let (_, _, rows) = client
                .read_scrollback(&self.target, target, 0, limit.max(1))
                .await?;
            let mut out = String::new();
            for row in rows {
                out.push_str(&crate::strip_sgr(&row));
                out.push('\n');
            }
            Ok(out)
        } else {
            Err(invalid("daemon does not support scrollback retrieval"))
        }
    }

    pub(super) async fn scrollback_page(
        &self,
        req: ScrollRequest,
    ) -> io::Result<(ScrollbackPage, bool)> {
        let mut client = Client::connect_negotiated(
            &self.target,
            ANSI_DISPLAY,
            SCROLLBACK | SCROLLBACK_PAGE | SCROLLBACK_WRAPS | EXTENDED_SGR,
            IO_TIMEOUT,
        )
        .await?;
        let target = req.attachment.target();
        if client.supports(SCROLLBACK_PAGE) {
            client
                .send(Message::ScrollbackPageQuery {
                    target,
                    position: req.position,
                    before: req.before,
                    limit: req.limit,
                })
                .await?;
            return match client.receive().await? {
                Message::ScrollbackPage(page)
                    if page.wrap_cols.is_some() == client.supports(SCROLLBACK_WRAPS) =>
                {
                    Ok((page, true))
                }
                _ => Err(invalid("unexpected scrollback page response")),
            };
        }
        if !client.supports(SCROLLBACK) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "daemon has no paginated scrollback",
            ));
        }
        let offset = req
            .legacy_offset
            .saturating_sub(u32::from(req.limit - req.before));
        let (total_lines, offset, rows) = client
            .read_scrollback(&self.target, target, offset, req.limit)
            .await?;
        Ok((
            ScrollbackPage {
                first: 0,
                live: u64::from(total_lines),
                start: u64::from(total_lines - offset - rows.len() as u32),
                rows,
                wrap_cols: None,
            },
            false,
        ))
    }

    pub async fn search(
        &self,
        target: PaneTarget,
        query: String,
        case_sensitive: bool,
        regex: bool,
        max_matches: u16,
    ) -> io::Result<ServerSearchResults> {
        let mut client =
            Client::connect_with_timeout(&self.target, ANSI_DISPLAY | SCROLLBACK, IO_TIMEOUT)
                .await?;
        let mut flags = 0u8;
        if case_sensitive {
            flags |= SEARCH_CASE_SENSITIVE;
        }
        if regex {
            flags |= SEARCH_REGEX;
        }
        client
            .send(Message::SearchQuery {
                target,
                query,
                flags,
                max_matches,
            })
            .await?;
        match client.receive().await? {
            Message::SearchResults {
                total_scrollback,
                screen_rows,
                truncated,
                hits,
            } => Ok(ServerSearchResults {
                total_scrollback,
                screen_rows,
                truncated,
                hits,
            }),
            _ => Err(invalid("unexpected search results response")),
        }
    }
}

impl Terminal {
    pub fn spawn(
        runtime: &Handle,
        ctx: &egui::Context,
        viewport: egui::ViewportId,
        session: &Session,
        connection: Connection,
        launch: Launch,
    ) -> Self {
        let (display_tx, display) = watch::channel(Display {
            status: Status::Connecting,
            generation: 0,
            screen: None,
            pane_id: None,
            title: String::new(),
            hyperlinks: Vec::new(),
        });
        let (name_tx, resolved_name) = watch::channel(None);
        let (size, sizes) = watch::channel(Size::DEFAULT);
        let (input, inbox) = mpsc::channel(INPUT_QUEUE);
        let (scroll_req, scroll_rx) = watch::channel(None);
        let (scroll_tx, scroll_cache) = watch::channel(ScrollbackCache::empty());

        let session_attach = session.clone();
        let conn_attach = connection.clone();
        let ctx_attach = ctx.clone();
        let worker = runtime.spawn(async move {
            let updates = Updates {
                display: &display_tx,
                ctx: &ctx_attach,
                viewport,
            };
            let result = drive(
                conn_attach,
                &session_attach,
                launch,
                sizes,
                inbox,
                &updates,
                &name_tx,
            )
            .await;
            let mut missing_on_attach = false;
            display_tx.send_modify(|display| {
                display.status = match result {
                    Ok(status) => Status::Exited(status),
                    Err(error) => {
                        missing_on_attach = display.screen.is_none()
                            && client::daemon_error_code(&error) == Some(ErrorCode::Missing);
                        Status::Failed {
                            message: error.to_string(),
                            missing_on_attach,
                        }
                    }
                };
            });
            ctx_attach.request_repaint_of(viewport);
            if missing_on_attach && viewport != egui::ViewportId::ROOT {
                ctx_attach.request_repaint_of(egui::ViewportId::ROOT);
            }
        });

        let ctx_scroll = ctx.clone();
        let scroll_worker = runtime.spawn(async move {
            drive_scrollback(connection, scroll_rx, scroll_tx, ctx_scroll, viewport).await;
        });

        Self {
            #[cfg(target_os = "linux")]
            glyph_cache: None,
            display,
            resolved_name,
            size,
            input,
            generation: 0,
            worker,
            scroll_worker,
            scroll_req,
            scroll_cache,
            scroll: ScrollViewport::default(),
            scroll_hint_seen: false,
            focus_pending: true,
            selection: None,
            drag_scroll_fraction: 0.0,
            alternate_scroll_fraction: 0.0,
            paste: None,
            clipboard: None,
            input_notice: None,
            last_mouse: None,
        }
    }
}

async fn drive_scrollback(
    connection: Connection,
    mut requests: watch::Receiver<Option<ScrollRequest>>,
    cache_tx: watch::Sender<Arc<ScrollbackCache>>,
    ctx: egui::Context,
    viewport: egui::ViewportId,
) {
    let mut parser = vt100::Parser::new(
        std::num::NonZeroU16::new(1).unwrap(),
        Size::DEFAULT.cols(),
        0,
    );
    while requests.changed().await.is_ok() {
        let Some(req) = *requests.borrow_and_update() else {
            continue;
        };
        let mut result = connection.scrollback_page(req).await;
        if let Ok((page, false)) = &result
            && requests
                .borrow()
                .is_some_and(|latest| latest.attachment == req.attachment)
            && req.legacy_offset > page.live as u32
            && page.live > 0
        {
            let retry = ScrollRequest {
                legacy_offset: page.live as u32,
                ..req
            };
            result = connection.scrollback_page(retry).await;
        }
        if requests
            .borrow()
            .is_none_or(|latest| latest.attachment != req.attachment)
        {
            continue;
        }
        match result {
            Ok((page, includes_live)) => {
                cache_tx.send_replace(Arc::new(ScrollbackCache::from_page(
                    page,
                    includes_live,
                    req,
                    &mut parser,
                )));
                ctx.request_repaint_of(viewport);
            }
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                cache_tx.send_replace(Arc::new(ScrollbackCache {
                    request: Some(req),
                    supported: false,
                    ..ScrollbackCache::default()
                }));
                ctx.request_repaint_of(viewport);
            }
            Err(_) => {}
        }
    }
}

async fn drive(
    connection: Connection,
    session: &Session,
    launch: Launch,
    sizes: watch::Receiver<Size>,
    input: mpsc::Receiver<(u64, Vec<u8>)>,
    updates: &Updates<'_>,
    name_tx: &watch::Sender<Option<String>>,
) -> io::Result<i32> {
    let mut name = session.name.parse::<Name>()?;
    connection.prepare().await?;
    match launch {
        Launch::Attach => {}
        #[cfg(test)]
        Launch::New { source } => {
            let mut client = Client::connect_negotiated(
                &connection.target,
                ATTACH_CAPABILITIES,
                WORKING_DIRECTORY,
                IO_TIMEOUT,
            )
            .await?;
            let request = match source {
                Some(source) if client.supports(WORKING_DIRECTORY) => Message::NewFrom {
                    name: name.clone(),
                    source,
                },
                _ => Message::New(name.clone()),
            };
            client.send(request).await?;
            match client.reply().await? {
                Some(
                    Message::Ok
                    | Message::Error {
                        code: ErrorCode::Exists,
                        ..
                    },
                ) => {}
                response => {
                    require_response(response)?;
                    return Err(invalid("unexpected new-session response"));
                }
            }
        }
        Launch::NewAuto { source } => {
            let mut client = Client::connect_negotiated(
                &connection.target,
                ATTACH_CAPABILITIES,
                WORKING_DIRECTORY | AUTO_SESSION_NAME,
                IO_TIMEOUT,
            )
            .await?;
            if client.supports(AUTO_SESSION_NAME) {
                client.send(Message::NewAuto { source }).await?;
                match client.reply().await? {
                    Some(Message::SessionCreated(created)) => {
                        name = created;
                        name_tx.send_replace(Some(name.to_string()));
                        updates.ctx.request_repaint_of(egui::ViewportId::ROOT);
                    }
                    response => {
                        require_response(response)?;
                        return Err(invalid("unexpected auto-session response"));
                    }
                }
            } else {
                let start_num = name
                    .to_string()
                    .strip_prefix("shell-")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(1);
                let mut candidate = name.clone();
                let mut created = None;
                for step in 0..=MAX_SESSIONS {
                    if step > 0 {
                        let n = ((start_num - 1 + step) % (MAX_SESSIONS + 1)) + 1;
                        candidate = format!("shell-{n}").parse()?;
                        client = Client::connect_negotiated(
                            &connection.target,
                            ATTACH_CAPABILITIES,
                            WORKING_DIRECTORY,
                            IO_TIMEOUT,
                        )
                        .await?;
                    }
                    let request = match &source {
                        Some(source) if client.supports(WORKING_DIRECTORY) => Message::NewFrom {
                            name: candidate.clone(),
                            source: source.clone(),
                        },
                        _ => Message::New(candidate.clone()),
                    };
                    client.send(request).await?;
                    match client.reply().await? {
                        Some(Message::Ok) => {
                            created = Some(candidate);
                            break;
                        }
                        Some(Message::Error {
                            code: ErrorCode::Exists,
                            ..
                        }) => continue,
                        response => {
                            require_response(response)?;
                            return Err(invalid("unexpected new-session response"));
                        }
                    }
                }
                let Some(actual) = created else {
                    return Err(io::Error::other("could not allocate an unused shell name"));
                };
                name = actual;
                name_tx.send_replace(Some(name.to_string()));
                updates.ctx.request_repaint_of(egui::ViewportId::ROOT);
            }
        }
    }
    drive_session(
        &connection.target,
        name,
        connection.target.local_path().is_none(),
        sizes,
        input,
        updates,
    )
    .await
}

pub(super) async fn drive_session(
    target: &Target,
    name: Name,
    resume_on_loss: bool,
    mut sizes: watch::Receiver<Size>,
    mut input: mpsc::Receiver<(u64, Vec<u8>)>,
    updates: &Updates<'_>,
) -> io::Result<i32> {
    let attachment = AttachTarget::Session(name);
    let optional = MULTI_ATTACH | TERMINAL_META | EXTENDED_SGR | KEYBOARD_MODES | ALTERNATE_SCREEN;
    let mut client =
        Client::connect_negotiated(target, ATTACH_CAPABILITIES, optional, IO_TIMEOUT).await?;
    let size = *sizes.borrow_and_update();
    let mut initial = client.attach(&attachment, size).await?;
    let identity = initial.identity;
    loop {
        let result = drive_attached(&mut client, &mut sizes, &mut input, updates, initial).await;
        if !resume_on_loss || !result.as_ref().is_err_and(Reconnect::transport_lost) {
            return result;
        }
        drop(client);
        let mut reconnect = Reconnect::new(identity);
        updates.reconnecting();
        while input.try_recv().is_ok() {}
        (client, initial) = reconnect
            .attach(
                target,
                || Ok(*sizes.borrow()),
                ATTACH_CAPABILITIES,
                optional,
                IO_TIMEOUT,
            )
            .await?;
        while input.try_recv().is_ok() {}
    }
}

async fn drive_attached(
    client: &mut Client,
    sizes: &mut watch::Receiver<Size>,
    input: &mut mpsc::Receiver<(u64, Vec<u8>)>,
    updates: &Updates<'_>,
    initial: Snapshot,
) -> io::Result<i32> {
    let mut projection = Projection::new();
    projection.apply(Message::Snapshot {
        seq: 0,
        size: initial.size,
        ansi: initial.ansi,
    })?;
    let generation = updates.publish_initial(&projection, initial.identity.pane_id);
    let latest = *sizes.borrow_and_update();
    if latest != initial.requested {
        client.send(Message::Resize(latest)).await?;
    }
    let mut deadline = None;
    loop {
        tokio::select! {
            changed = sizes.changed() => {
                if changed.is_err() { return Ok(0); }
                let size = *sizes.borrow_and_update();
                client.send(Message::Resize(size)).await?;
            }
            bytes = input.recv() => {
                let Some((epoch, bytes)) = bytes else { return Ok(0); };
                if epoch != generation { continue; }
                for chunk in bytes.chunks(MAX_INPUT) {
                    client.send(Message::Input(chunk.to_vec())).await?;
                }
            }
            message = async {
                if deadline.is_none() && !client.reader.start().await? { return require_response(None); }
                let end = *deadline.get_or_insert_with(|| Instant::now() + IO_TIMEOUT);
                timeout_at(end, client.reader.read()).await?.and_then(require_response)
            } => {
                deadline = None;
                match message? {
                    Message::Exit(status) => return Ok(status),
                    Message::TerminalMeta { title, hyperlinks } => {
                        updates.publish_meta(title, hyperlinks);
                    }
                    frame => {
                        projection.apply(frame)?;
                        updates.publish(&projection);
                    }
                }
            }
        }
    }
}
