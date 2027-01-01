use std::io::{self, Write};

use serde_json::{Value, json};
use teatime_protocol::{SessionDetail, SessionInfo};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::client::SessionListing;

const MIN_TITLE_WIDTH: usize = 8;
const COL_GAP: &str = "  ";
const ANSI_DIM: &str = "\x1b[2m";
const ANSI_GREEN: &str = "\x1b[32m";
const ANSI_RESET: &str = "\x1b[0m";

pub fn format_age(age_secs: u64) -> String {
    if age_secs < 60 {
        format!("{age_secs}s")
    } else if age_secs < 3600 {
        format!("{}m", age_secs / 60)
    } else if age_secs < 86_400 {
        let hours = age_secs / 3600;
        let minutes = (age_secs % 3600) / 60;
        if minutes == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h{minutes}m")
        }
    } else {
        let days = age_secs / 86_400;
        let hours = (age_secs % 86_400) / 3600;
        if hours == 0 {
            format!("{days}d")
        } else {
            format!("{days}d{hours}h")
        }
    }
}

pub fn format_state(attachments: u16) -> String {
    match attachments {
        0 => "detached".to_owned(),
        1 => "attached".to_owned(),
        count => format!("attached ({count})"),
    }
}

pub fn format_panes(windows: u8, panes: u8) -> String {
    if windows <= 1 {
        panes.to_string()
    } else {
        format!("{panes} ({windows}w)")
    }
}

pub fn shorten_home(path: &str, home: Option<&str>) -> String {
    if let Some(home) = home {
        let home = home.trim_end_matches('/');
        if !home.is_empty() {
            if path == home {
                return "~".to_owned();
            }
            if let Some(rest) = path.strip_prefix(home)
                && rest.starts_with('/')
            {
                return format!("~{rest}");
            }
        }
    }
    path.to_owned()
}

pub fn display_title(title: &str, cwd: &str, home: Option<&str>) -> String {
    if !title.is_empty() {
        title.to_owned()
    } else if !cwd.is_empty() {
        shorten_home(cwd, home)
    } else {
        "-".to_owned()
    }
}

pub fn truncate_display(text: &str, max_width: usize) -> String {
    if text.width() <= max_width {
        return text.to_owned();
    }
    if max_width == 0 {
        return String::new();
    }
    if max_width == 1 {
        return "…".to_owned();
    }
    let budget = max_width - 1;
    let mut used = 0;
    let mut out = String::new();
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w > budget {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

pub fn listing_to_json(listing: &SessionListing) -> Value {
    match listing {
        SessionListing::Detailed(entries) => Value::Array(
            entries
                .iter()
                .map(|s| {
                    json!({
                        "name": s.name.to_string(),
                        "pid": s.pid,
                        "windows": s.windows,
                        "panes": s.panes,
                        "attachments": s.attachments,
                        "age_secs": s.age_secs,
                        "title": s.title,
                        "cwd": s.cwd,
                    })
                })
                .collect(),
        ),
        SessionListing::Legacy(entries) => Value::Array(
            entries
                .iter()
                .map(|s| {
                    json!({
                        "name": s.name.to_string(),
                        "pid": s.pid,
                    })
                })
                .collect(),
        ),
    }
}

pub fn write_listing(
    out: &mut impl Write,
    listing: &SessionListing,
    tty_width: Option<usize>,
    color: bool,
    home: Option<&str>,
) -> io::Result<()> {
    let Some(term_width) = tty_width else {
        return write_tsv(out, listing);
    };
    match listing {
        SessionListing::Detailed(entries) if entries.is_empty() => write_empty(out, color),
        SessionListing::Legacy(entries) if entries.is_empty() => write_empty(out, color),
        SessionListing::Detailed(entries) => {
            write_detailed_table(out, entries, term_width, color, home)
        }
        SessionListing::Legacy(entries) => write_legacy_table(out, entries, color),
    }
}

fn write_empty(out: &mut impl Write, color: bool) -> io::Result<()> {
    if color {
        writeln!(out, "{ANSI_DIM}No active sessions.{ANSI_RESET}")
    } else {
        writeln!(out, "No active sessions.")
    }
}

fn write_tsv(out: &mut impl Write, listing: &SessionListing) -> io::Result<()> {
    match listing {
        SessionListing::Detailed(entries) => {
            for entry in entries {
                writeln!(out, "{}\t{}", entry.name, entry.pid)?;
            }
        }
        SessionListing::Legacy(entries) => {
            for entry in entries {
                writeln!(out, "{}\t{}", entry.name, entry.pid)?;
            }
        }
    }
    Ok(())
}

fn write_legacy_table(
    out: &mut impl Write,
    entries: &[SessionInfo],
    color: bool,
) -> io::Result<()> {
    let name_width = entries
        .iter()
        .map(|e| e.name.to_string().width())
        .max()
        .unwrap_or(0)
        .max("SESSION".len());
    if color {
        writeln!(
            out,
            "{ANSI_DIM}{:<name_width$}{COL_GAP}PID{ANSI_RESET}",
            "SESSION"
        )?;
    } else {
        writeln!(out, "{:<name_width$}{COL_GAP}PID", "SESSION")?;
    }
    for entry in entries {
        let name = entry.name.to_string();
        if color {
            writeln!(
                out,
                "{name:<name_width$}{COL_GAP}{ANSI_DIM}{}{ANSI_RESET}",
                entry.pid
            )?;
        } else {
            writeln!(out, "{name:<name_width$}{COL_GAP}{}", entry.pid)?;
        }
    }
    Ok(())
}

struct DetailedRow {
    name: String,
    state: String,
    attached: bool,
    panes: String,
    age: String,
    title: String,
    pid: String,
}

fn write_detailed_table(
    out: &mut impl Write,
    entries: &[SessionDetail],
    term_width: usize,
    color: bool,
    home: Option<&str>,
) -> io::Result<()> {
    let rows: Vec<DetailedRow> = entries
        .iter()
        .map(|entry| DetailedRow {
            name: entry.name.to_string(),
            state: format_state(entry.attachments),
            attached: entry.attachments > 0,
            panes: format_panes(entry.windows, entry.panes),
            age: format_age(entry.age_secs),
            title: display_title(&entry.title, &entry.cwd, home),
            pid: entry.pid.to_string(),
        })
        .collect();

    let w_name = rows
        .iter()
        .map(|r| r.name.width())
        .max()
        .unwrap_or(0)
        .max("SESSION".len());
    let w_state = rows
        .iter()
        .map(|r| r.state.width())
        .max()
        .unwrap_or(0)
        .max("STATE".len());
    let w_panes = rows
        .iter()
        .map(|r| r.panes.width())
        .max()
        .unwrap_or(0)
        .max("PANES".len());
    let w_age = rows
        .iter()
        .map(|r| r.age.width())
        .max()
        .unwrap_or(0)
        .max("AGE".len());
    let w_pid = rows
        .iter()
        .map(|r| r.pid.width())
        .max()
        .unwrap_or(0)
        .max("PID".len());

    let fixed_width = w_name + w_state + w_panes + w_age + w_pid + COL_GAP.len() * 5;
    let title_budget = term_width.saturating_sub(fixed_width).max(MIN_TITLE_WIDTH);
    let max_title = rows.iter().map(|r| r.title.width()).max().unwrap_or(0);
    let w_title = max_title.min(title_budget).max("TITLE".len());

    if color {
        writeln!(
            out,
            "{ANSI_DIM}{:<w_name$}{COL_GAP}{:<w_state$}{COL_GAP}{:<w_panes$}{COL_GAP}{:<w_age$}{COL_GAP}{:<w_title$}{COL_GAP}PID{ANSI_RESET}",
            "SESSION", "STATE", "PANES", "AGE", "TITLE"
        )?;
    } else {
        writeln!(
            out,
            "{:<w_name$}{COL_GAP}{:<w_state$}{COL_GAP}{:<w_panes$}{COL_GAP}{:<w_age$}{COL_GAP}{:<w_title$}{COL_GAP}PID",
            "SESSION", "STATE", "PANES", "AGE", "TITLE"
        )?;
    }

    for row in rows {
        let title = truncate_display(&row.title, w_title);
        let title_pad = w_title.saturating_sub(title.width());
        let state_pad = w_state.saturating_sub(row.state.width());
        if color {
            let state_style = if row.attached { ANSI_GREEN } else { ANSI_DIM };
            writeln!(
                out,
                "{:<w_name$}{COL_GAP}{state_style}{}{ANSI_RESET}{:state_pad$}{COL_GAP}{:<w_panes$}{COL_GAP}{:<w_age$}{COL_GAP}{title}{:title_pad$}{COL_GAP}{ANSI_DIM}{}{ANSI_RESET}",
                row.name, row.state, "", row.panes, row.age, "", row.pid
            )?;
        } else {
            writeln!(
                out,
                "{:<w_name$}{COL_GAP}{}{:state_pad$}{COL_GAP}{:<w_panes$}{COL_GAP}{:<w_age$}{COL_GAP}{title}{:title_pad$}{COL_GAP}{}",
                row.name, row.state, "", row.panes, row.age, "", row.pid
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_detail(
        name: &str,
        pid: u32,
        attachments: u16,
        title: &str,
        cwd: &str,
    ) -> SessionDetail {
        SessionDetail {
            name: name.parse().unwrap(),
            pid,
            windows: 1,
            panes: 1,
            attachments,
            age_secs: 6_660,
            title: title.to_owned(),
            cwd: cwd.to_owned(),
        }
    }

    #[test]
    fn formats_compact_ages_and_home_paths() {
        assert_eq!(format_age(0), "0s");
        assert_eq!(format_age(59), "59s");
        assert_eq!(format_age(60), "1m");
        assert_eq!(format_age(3_600), "1h");
        assert_eq!(format_age(6_660), "1h51m");
        assert_eq!(format_age(86_400), "1d");
        assert_eq!(format_age(90_000), "1d1h");
        assert_eq!(shorten_home("/home/niels", Some("/home/niels")), "~");
        assert_eq!(
            shorten_home("/home/niels/src/teatime", Some("/home/niels/")),
            "~/src/teatime"
        );
        assert_eq!(
            shorten_home("/home/niels2/src", Some("/home/niels")),
            "/home/niels2/src"
        );
    }

    #[test]
    fn tty_table_aligns_truncates_and_handles_empty_and_legacy() {
        let mut empty = Vec::new();
        write_listing(
            &mut empty,
            &SessionListing::Detailed(Vec::new()),
            Some(80),
            false,
            None,
        )
        .unwrap();
        assert_eq!(String::from_utf8(empty).unwrap(), "No active sessions.\n");

        let details = vec![
            sample_detail("dev", 1001, 1, "", "/home/niels/src/rust/teatime"),
            SessionDetail {
                windows: 2,
                panes: 3,
                age_secs: 90,
                ..sample_detail("work", 1002, 0, "nvim — very-long-filename.rs", "/tmp")
            },
        ];
        let listing = SessionListing::Detailed(details);

        // Non-TTY stays headerless TSV.
        let mut piped = Vec::new();
        write_listing(&mut piped, &listing, None, false, Some("/home/niels")).unwrap();
        assert_eq!(String::from_utf8(piped).unwrap(), "dev\t1001\nwork\t1002\n");

        // Narrow TTY truncates TITLE with ellipsis.
        let mut narrow = Vec::new();
        write_listing(&mut narrow, &listing, Some(52), false, Some("/home/niels")).unwrap();
        let rendered = String::from_utf8(narrow).unwrap();
        let lines: Vec<_> = rendered.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("SESSION"));
        assert!(lines[0].ends_with("PID"));
        assert!(lines[1].contains("attached"));
        assert!(lines[1].contains("~/src/rust"));
        assert!(lines[2].contains("detached"));
        assert!(lines[2].contains("3 (2w)"));
        assert!(lines[2].contains('…'));
        for line in &lines {
            assert!(line.width() <= 52, "line exceeded width: {line}");
        }

        // Legacy daemon renders clean 2-column table.
        let legacy = SessionListing::Legacy(vec![SessionInfo {
            name: "old".parse().unwrap(),
            pid: 4242,
        }]);
        let mut out = Vec::new();
        write_listing(&mut out, &legacy, Some(80), false, None).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "SESSION  PID\nold      4242\n"
        );
    }

    #[test]
    fn truncate_handles_wide_unicode_cells() {
        assert_eq!(truncate_display("界界界界", 5), "界界…");
        assert_eq!(truncate_display("界界", 4), "界界");
        assert_eq!(truncate_display("abc", 1), "…");
    }
}
