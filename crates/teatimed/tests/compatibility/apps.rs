//! Interactive applications running inside real daemon-owned PTYs.
use super::*;
use std::io::Write;
use teatime_protocol::{EXTENDED_SGR, KEYBOARD_MODES, SCROLLBACK_PAGE, ScrollbackPosition};

pub(super) fn installed(program: &str) -> bool {
    let available = Command::new("/bin/sh")
        .args(["-c", r#"command -v "$1""#, "check", program])
        .stdout(Stdio::null())
        .status()
        .unwrap()
        .success();
    if !available {
        // Keep skips visible even when the Rust test harness captures output.
        writeln!(
            io::stderr().lock(),
            "SKIP interactive {program}: missing from PATH"
        )
        .unwrap();
    }
    available
}

struct App {
    daemon: Daemon,
    peer: Peer,
    parser: vt100::Parser,
    name: Name,
}

impl App {
    async fn start(command: &str) -> Self {
        let daemon = Daemon::start(Path::new("/bin/sh"), 512).await;
        let name: Name = "interactive".parse().unwrap();
        daemon.create(&name).await;
        fs::write(daemon.directory.join("sample"), "FIRST_LINE\nSECOND_LINE\n").unwrap();
        // Keep the sentinels out of PTY input so local echo cannot satisfy a test.
        fs::write(
            daemon.directory.join("run.sh"),
            format!(
                r#"stty -g > before
printf '\033[2J\033[HPRIMARY_SCREEN\n'
{command}
status=$?
stty -g > after
printf '\nAPP_EXIT_%s\n' "$status"
"#
            ),
        )
        .unwrap();
        let size = Size::new(24, 96).unwrap();
        let mut peer =
            Peer::connect(&daemon.socket, ANSI_DISPLAY | EXTENDED_SGR | KEYBOARD_MODES).await;
        peer.send(Message::Attach {
            name: name.clone(),
            size,
        })
        .await;
        let parser = vt100::Parser::new(size.rows(), size.cols(), 0);
        let mut app = Self {
            daemon,
            peer,
            parser,
            name,
        };
        app.input("sh run.sh\r").await;
        app
    }

    async fn input(&mut self, keys: &str) {
        self.peer
            .send(Message::Input(keys.as_bytes().to_vec()))
            .await;
    }

    async fn paste(&mut self, text: &str) {
        if self.parser.screen().bracketed_paste() {
            self.input(&format!("\x1b[200~{text}\x1b[201~")).await;
        } else {
            self.input(text).await;
        }
    }

    async fn visible(&mut self, text: &str) {
        wait_for_screen(&mut self.peer, &mut self.parser, text).await;
    }

    async fn resize(&mut self) {
        let size = Size::new(32, 112).unwrap();
        self.peer.send(Message::Resize(size)).await;
        wait_until(&mut self.peer, &mut self.parser, "resize", |screen| {
            screen.size() == (size.rows(), size.cols())
        })
        .await;
    }

    async fn click(&mut self, col: usize, row: usize) {
        wait_until(&mut self.peer, &mut self.parser, "mouse reporting", |s| {
            s.mouse_protocol_mode() != vt100::MouseProtocolMode::None
        })
        .await;
        if self.parser.screen().mouse_protocol_encoding() == vt100::MouseProtocolEncoding::Sgr {
            self.input(&format!("\x1b[<0;{col};{row}M\x1b[<0;{col};{row}m"))
                .await;
        } else {
            // These coordinates fit in one byte under both legacy encodings.
            assert!(col < 96 && row < 96);
            let x = char::from(col as u8 + 32);
            let y = char::from(row as u8 + 32);
            self.input(&format!("\x1b[M {x}{y}\x1b[M#{x}{y}")).await;
        }
    }

    async fn check_alternate(&self, alternate: bool) {
        // The ANSI projection flattens the active buffer. The server exposes
        // live scrollback rows only on the primary screen.
        let mut query = Peer::connect(&self.daemon.socket, ANSI_DISPLAY | SCROLLBACK_PAGE).await;
        query
            .send(Message::ScrollbackPageQuery {
                target: PaneTarget::Session(self.name.clone()),
                position: ScrollbackPosition::BeforeLive(0),
                before: 0,
                limit: 1,
            })
            .await;
        let Message::ScrollbackPage(page) = query.receive().await else {
            panic!("missing live page");
        };
        assert_eq!(page.rows.len(), usize::from(!alternate));
        assert_eq!(
            self.parser.screen().contents().contains("PRIMARY_SCREEN"),
            !alternate
        );
    }

    async fn search_wide(&self) {
        let mut query = Peer::connect(&self.daemon.socket, ANSI_DISPLAY | SCROLLBACK).await;
        query
            .send(Message::SearchQuery {
                target: PaneTarget::Session(self.name.clone()),
                query: "P3界X".into(),
                flags: SEARCH_CASE_SENSITIVE,
                max_matches: 10,
            })
            .await;
        let Message::SearchResults {
            hits,
            total_scrollback,
            ..
        } = query.receive().await
        else {
            panic!("missing search reply");
        };
        assert!(
            hits.iter()
                .any(|hit| hit.line >= total_scrollback && hit.len == 5)
        );
    }

    async fn finish(&mut self, quit: &str) {
        self.input(quit).await;
        self.visible("APP_EXIT_0").await;
        self.check_alternate(false).await;
        let screen = self.parser.screen();
        assert!(!screen.bracketed_paste());
        assert_eq!(screen.mouse_protocol_mode(), vt100::MouseProtocolMode::None);
        let before = fs::read(self.daemon.directory.join("before")).unwrap();
        assert!(!before.is_empty());
        assert_eq!(
            before,
            fs::read(self.daemon.directory.join("after")).unwrap()
        );
        self.input("printf 'RECOVERED_%s\\n' SHELL\r").await;
        self.visible("RECOVERED_SHELL").await;
        self.daemon.shutdown().await;
    }
}

#[tokio::test]
async fn zsh_bracketed_paste_and_resize() {
    if !installed("zsh") {
        return;
    }
    let mut app = App::start("PS1='ZSH_READY> ' zsh -fi").await;
    wait_until(&mut app.peer, &mut app.parser, "zsh line editor", |s| {
        s.bracketed_paste() && s.contents().contains("ZSH_READY>")
    })
    .await;
    app.resize().await;
    app.paste("printf 'RESULT_%s\\n' 'P3界X'\nstty size").await;
    app.visible("stty size").await;
    assert!(!app.parser.screen().contents().contains("RESULT_P3界X"));
    app.input("\r").await;
    app.visible("RESULT_P3界X").await;
    app.visible("32 112").await;
    app.search_wide().await;
    app.finish("exit\r").await;
}

async fn editor(program: &str) {
    if !installed(program) {
        return;
    }
    let mouse = if program == "vim" { "ttymouse=sgr" } else { "" };
    let mut app = App::start(&format!(
        "{program} -Nu NONE -i NONE -n +'set {mouse} mouse=a laststatus=2 statusline=S%{{&lines}}x%{{&columns}}' sample"
    )).await;
    app.visible("S24x96").await;
    app.check_alternate(true).await;
    app.resize().await;
    app.visible("S32x112").await;
    app.click(1, 2).await;
    app.input("i").await;
    app.paste("P3界X").await;
    app.visible("P3界XSECOND_LINE").await;
    app.search_wide().await;
    let escape = app
        .parser
        .screen()
        .enhanced_key(27, false, false, false)
        .unwrap_or_else(|| "\x1b".into());
    app.finish(&format!("{escape}:wq\r")).await;
    assert_eq!(
        fs::read_to_string(app.daemon.directory.join("sample")).unwrap(),
        "FIRST_LINE\nP3界XSECOND_LINE\n"
    );
}

#[tokio::test]
async fn vim_mouse_paste_and_resize() {
    editor("vim").await;
}

#[tokio::test]
async fn neovim_mouse_paste_and_resize() {
    editor("nvim").await;
}

#[tokio::test]
async fn htop_mouse_filter_and_resize() {
    if !installed("htop") {
        return;
    }
    let mut app = App::start("htop -p $$").await;
    app.visible("F4Filter").await;
    app.check_alternate(true).await;
    app.resize().await;
    wait_until(
        &mut app.peer,
        &mut app.parser,
        "resized function bar",
        |s| {
            s.rows(0, 112)
                .last()
                .is_some_and(|row| row.contains("F4Filter"))
        },
    )
    .await;
    let bar = app.parser.screen().rows(0, 112).last().unwrap();
    app.click(bar.find("F4Filter").unwrap() + 4, 32).await;
    app.visible("Filter:").await;
    app.paste("run.sh").await;
    wait_until(&mut app.peer, &mut app.parser, "applied filter", |s| {
        s.rows(0, 112)
            .last()
            .is_some_and(|row| row.contains("run.sh"))
    })
    .await;
    app.finish("\rq").await;
}
