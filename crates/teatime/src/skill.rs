use std::{
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use teatime_config::storage::{lock, write, write_bytes};
use teatime_protocol::invalid;
use teatime_unix::paths::{absolute_env, user_home};

const SKILLS: &[(&str, &[u8])] = &[
    (
        "teatime",
        include_bytes!("../../../packaging/skills/teatime/SKILL.md"),
    ),
    (
        "teatime-migrate",
        include_bytes!("../../../packaging/skills/teatime-migrate/SKILL.md"),
    ),
    (
        "teatime-remote",
        include_bytes!("../../../packaging/skills/teatime-remote/SKILL.md"),
    ),
];
const HOOK_MARKER: &str = "Teatime CLI availability";
const CURSOR_HOOK_MARKER: &str = "Teatime CLI is available.";
const PLAIN_HOOK_COMMAND: &str = "if command -v teatime >/dev/null 2>&1; then printf '%s\\n' 'Teatime CLI is available. Use the Teatime skills for session management, configuration migration, and remote host onboarding when requested.'; fi";
const COPILOT_HOOK_COMMAND: &str = "if command -v teatime >/dev/null 2>&1; then printf '%s\\n' '{\"additionalContext\":\"Teatime CLI is available. Use the Teatime skills for session management, configuration migration, and remote host onboarding when requested.\"}'; else printf '%s\\n' '{}'; fi";
const GEMINI_HOOK_NAME: &str = "teatime";
const GEMINI_HOOK_COMMAND: &str = "if command -v teatime >/dev/null 2>&1; then printf '%s\\n' '{\"hookSpecificOutput\":{\"hookEventName\":\"SessionStart\",\"additionalContext\":\"Teatime CLI is available. Use the Teatime skills for session management, configuration migration, and remote host onboarding when requested.\"}}'; else printf '%s\\n' '{}'; fi";
const ANTIGRAVITY_HOOK_NAME: &str = "teatime";
const ANTIGRAVITY_HOOK_COMMAND: &str = "if command -v teatime >/dev/null 2>&1; then printf '%s\\n' '{\"injectSteps\":[{\"systemMessage\":{\"systemMessage\":\"Teatime CLI is available. Use the Teatime skills for session management, configuration migration, and remote host onboarding when requested.\"}}]}'; else printf '%s\\n' '{}'; fi";
const CURSOR_HOOK_COMMAND: &str = "if command -v teatime >/dev/null 2>&1; then printf '%s\\n' '{\"additional_context\":\"Teatime CLI is available. Use the Teatime skills for session management, configuration migration, and remote host onboarding when requested.\"}'; else printf '%s\\n' '{}'; fi";

struct Adapter {
    name: &'static str,
    skills: fn(&Path) -> PathBuf,
    hooks: Option<HookAdapter>,
}

struct HookAdapter {
    path: fn(&Path) -> PathBuf,
    plan: fn(&Path, bool) -> io::Result<(Value, FileReport)>,
}

const ADAPTERS: &[Adapter] = &[
    Adapter {
        name: "codex",
        skills: |home| home.join(".agents/skills"),
        hooks: Some(HookAdapter {
            path: |home| {
                absolute_env("CODEX_HOME")
                    .unwrap_or_else(|| home.join(".codex"))
                    .join("hooks.json")
            },
            plan: plan_codex_hook,
        }),
    },
    Adapter {
        name: "claude",
        skills: |home| {
            absolute_env("CLAUDE_CONFIG_DIR")
                .unwrap_or_else(|| home.join(".claude"))
                .join("skills")
        },
        hooks: Some(HookAdapter {
            path: |home| {
                absolute_env("CLAUDE_CONFIG_DIR")
                    .unwrap_or_else(|| home.join(".claude"))
                    .join("settings.json")
            },
            plan: plan_claude_hook,
        }),
    },
    Adapter {
        name: "copilot",
        skills: |home| {
            absolute_env("COPILOT_HOME")
                .unwrap_or_else(|| home.join(".copilot"))
                .join("skills")
        },
        hooks: Some(HookAdapter {
            path: |home| {
                absolute_env("COPILOT_HOME")
                    .unwrap_or_else(|| home.join(".copilot"))
                    .join("hooks/teatime.json")
            },
            plan: plan_copilot_hook,
        }),
    },
    Adapter {
        name: "gemini",
        skills: |home| home.join(".gemini/skills"),
        hooks: Some(HookAdapter {
            path: |home| home.join(".gemini/settings.json"),
            plan: plan_gemini_hook,
        }),
    },
    Adapter {
        name: "antigravity",
        skills: |home| home.join(".gemini/config/skills"),
        hooks: Some(HookAdapter {
            path: |home| home.join(".gemini/config/hooks.json"),
            plan: plan_antigravity_hook,
        }),
    },
    Adapter {
        name: "cursor",
        skills: |home| home.join(".cursor/skills"),
        hooks: Some(HookAdapter {
            path: |home| home.join(".cursor/hooks.json"),
            plan: plan_cursor_hook,
        }),
    },
    Adapter {
        name: "opencode",
        skills: |home| {
            absolute_env("XDG_CONFIG_HOME")
                .unwrap_or_else(|| home.join(".config"))
                .join("opencode/skills")
        },
        hooks: None,
    },
    Adapter {
        name: "agents",
        skills: |home| home.join(".agents/skills"),
        hooks: None,
    },
];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Skipped,
    Unchanged,
    Installed,
    Updated,
    Missing,
    Outdated,
}

#[derive(Serialize)]
struct FileReport {
    status: Status,
    path: Option<String>,
    sha256: Option<String>,
}

impl FileReport {
    fn new(path: &Path, current: Option<&[u8]>, desired: &[u8], check: bool) -> Self {
        let hash = Sha256::digest(desired);
        let status = match current {
            Some(bytes) if Sha256::digest(bytes) == hash => Status::Unchanged,
            Some(_) if check => Status::Outdated,
            None if check => Status::Missing,
            Some(_) => Status::Updated,
            None => Status::Installed,
        };
        Self {
            status,
            path: Some(path.display().to_string()),
            sha256: Some(format!("{hash:x}")),
        }
    }

    fn print(&self, label: &str) -> io::Result<()> {
        let status = serde_json::to_value(self.status)?;
        println!(
            "{label}\t{}\t{}",
            status.as_str().unwrap_or_default(),
            self.path.as_deref().unwrap_or("-")
        );
        Ok(())
    }
}

#[derive(Serialize)]
struct Report {
    agent: &'static str,
    status: Status,
    skills: Vec<FileReport>,
    hooks: FileReport,
}

pub fn setup(agent: &str, check: bool, json: bool) -> io::Result<u8> {
    let adapter = ADAPTERS
        .iter()
        .find(|adapter| adapter.name == agent)
        .ok_or_else(unknown_agent_error)?;
    let home = user_home()?;
    let directory = (adapter.skills)(&home);
    let hooks = adapter
        .hooks
        .as_ref()
        .map(|hooks| ((hooks.path)(&home), hooks.plan));

    // Hold the lock across planning and writing. Check mode never creates files.
    let _lock = if check {
        None
    } else {
        Some(lock(
            hooks
                .as_ref()
                .map(|(path, _)| path.as_path())
                .unwrap_or(&directory.join(".teatime")),
        )?)
    };

    let (hook_file, hooks) = match &hooks {
        Some((path, plan)) => {
            let (document, report) = plan(path, check)?;
            (Some((path, document)), report)
        }
        None => (
            None,
            FileReport {
                status: Status::Skipped,
                path: None,
                sha256: None,
            },
        ),
    };
    let mut skills = Vec::with_capacity(SKILLS.len());
    for (name, bytes) in SKILLS {
        let path = directory.join(name).join("SKILL.md");
        let current = read_managed(&path)?;
        let report = FileReport::new(&path, current.as_deref(), bytes, check);
        skills.push((path, report, *bytes));
    }

    if !check {
        for (path, report, bytes) in &skills {
            if report.status != Status::Unchanged {
                write_bytes(path, bytes)?;
            }
        }
        if let Some((path, document)) = hook_file
            && hooks.status != Status::Unchanged
        {
            write(path, &document)?;
        }
    }

    let skills: Vec<_> = skills.into_iter().map(|(_, report, _)| report).collect();
    let status = skills
        .iter()
        .map(|report| report.status)
        .chain([hooks.status])
        .max()
        .unwrap_or(Status::Unchanged);
    let report = Report {
        agent: adapter.name,
        status,
        skills,
        hooks,
    };
    if json {
        crate::write_json(&report)?;
    } else {
        for skill in &report.skills {
            skill.print("skill")?;
        }
        report.hooks.print("hooks")?;
    }
    Ok(if check && status != Status::Unchanged {
        3
    } else {
        0
    })
}

fn read_managed(path: &Path) -> io::Result<Option<Vec<u8>>> {
    const LIMIT: u64 = 512 * 1024;
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io::Error::other(format!("{}: {error}", path.display()))),
    };
    if !file.metadata()?.is_file() {
        return Err(invalid(format!("{} is not a regular file", path.display())));
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(invalid(format!("{} exceeds 512 KiB", path.display())));
    }
    Ok(Some(bytes))
}

fn unknown_agent_error() -> io::Error {
    let names = ADAPTERS
        .iter()
        .map(|adapter| adapter.name)
        .collect::<Vec<_>>()
        .join(", ");
    invalid(format!("unknown agent; choose one of: {names}"))
}

fn plan_codex_hook(path: &Path, check: bool) -> io::Result<(Value, FileReport)> {
    plan_grouped_session_start_hook(
        path,
        check,
        "Codex",
        "^startup$",
        "statusMessage",
        HOOK_MARKER,
        json!({
            "type": "command",
            "command": PLAIN_HOOK_COMMAND,
            "timeout": 3,
            "statusMessage": HOOK_MARKER,
        }),
    )
}

fn plan_claude_hook(path: &Path, check: bool) -> io::Result<(Value, FileReport)> {
    plan_grouped_session_start_hook(
        path,
        check,
        "Claude Code",
        "startup",
        "statusMessage",
        HOOK_MARKER,
        json!({
            "type": "command",
            "command": PLAIN_HOOK_COMMAND,
            "timeout": 3,
            "statusMessage": HOOK_MARKER,
        }),
    )
}

fn plan_gemini_hook(path: &Path, check: bool) -> io::Result<(Value, FileReport)> {
    plan_grouped_session_start_hook(
        path,
        check,
        "Gemini CLI",
        "startup",
        "name",
        GEMINI_HOOK_NAME,
        json!({
            "name": GEMINI_HOOK_NAME,
            "type": "command",
            "command": GEMINI_HOOK_COMMAND,
            "timeout": 3000,
        }),
    )
}

fn plan_grouped_session_start_hook(
    path: &Path,
    check: bool,
    provider: &str,
    matcher: &str,
    marker_key: &str,
    marker_value: &str,
    desired: Value,
) -> io::Result<(Value, FileReport)> {
    let mut document = read_managed(path)?
        .map_or_else(
            || Ok(json!({})),
            |bytes| serde_json::from_slice::<Value>(&bytes),
        )
        .map_err(|error| invalid(format!("{}: {error}", path.display())))?;
    let root = document
        .as_object_mut()
        .ok_or_else(|| invalid(format!("{provider} hook configuration must be an object")))?;
    let events = root
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| invalid(format!("{provider} hooks must be an object")))?;
    let startup = events
        .entry("SessionStart")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| invalid(format!("{provider} SessionStart hooks must be an array")))?;
    let mut managed = startup
        .iter_mut()
        .filter_map(|group| group.get_mut("hooks").and_then(Value::as_array_mut))
        .flatten()
        .filter(|handler| handler[marker_key] == marker_value);
    let existing = managed.next();
    if managed.next().is_some() {
        return Err(invalid(format!(
            "multiple Teatime hooks in {provider} hooks"
        )));
    }
    let previous = existing.as_deref().map(serde_json::to_vec).transpose()?;
    let report = FileReport::new(
        path,
        previous.as_deref(),
        &serde_json::to_vec(&desired)?,
        check,
    );
    if let Some(existing) = existing {
        *existing = desired;
    } else {
        startup.push(json!({"matcher": matcher, "hooks": [desired]}));
    }
    Ok((document, report))
}

fn plan_copilot_hook(path: &Path, check: bool) -> io::Result<(Value, FileReport)> {
    let previous = match read_managed(path)? {
        Some(bytes) => {
            let document = serde_json::from_slice::<Value>(&bytes)
                .map_err(|error| invalid(format!("{}: {error}", path.display())))?;
            if !document.is_object() {
                return Err(invalid("Copilot hook file must be an object"));
            }
            Some(serde_json::to_vec(&document)?)
        }
        None => None,
    };
    let desired = json!({
        "version": 1,
        "hooks": {
            "sessionStart": [
                {
                    "type": "command",
                    "bash": COPILOT_HOOK_COMMAND,
                    "timeoutSec": 3,
                }
            ]
        }
    });
    let report = FileReport::new(
        path,
        previous.as_deref(),
        &serde_json::to_vec(&desired)?,
        check,
    );
    Ok((desired, report))
}

fn plan_antigravity_hook(path: &Path, check: bool) -> io::Result<(Value, FileReport)> {
    let mut document = read_managed(path)?
        .map_or_else(
            || Ok(json!({})),
            |bytes| serde_json::from_slice::<Value>(&bytes),
        )
        .map_err(|error| invalid(format!("{}: {error}", path.display())))?;
    let root = document
        .as_object_mut()
        .ok_or_else(|| invalid("Antigravity hooks.json must be an object"))?;
    let desired = json!({
        "SessionStart": [
            {
                "type": "command",
                "command": ANTIGRAVITY_HOOK_COMMAND,
                "timeout": 3,
            }
        ]
    });
    let previous = match root.get(ANTIGRAVITY_HOOK_NAME) {
        Some(existing) if existing.is_object() => Some(serde_json::to_vec(existing)?),
        Some(_) => return Err(invalid("Antigravity teatime hook must be an object")),
        None => None,
    };
    let report = FileReport::new(
        path,
        previous.as_deref(),
        &serde_json::to_vec(&desired)?,
        check,
    );
    root.insert(ANTIGRAVITY_HOOK_NAME.to_owned(), desired);
    Ok((document, report))
}

fn plan_cursor_hook(path: &Path, check: bool) -> io::Result<(Value, FileReport)> {
    let mut document = read_managed(path)?
        .map_or_else(
            || Ok(json!({})),
            |bytes| serde_json::from_slice::<Value>(&bytes),
        )
        .map_err(|error| invalid(format!("{}: {error}", path.display())))?;
    let root = document
        .as_object_mut()
        .ok_or_else(|| invalid("Cursor hooks.json must be an object"))?;
    match root.get("version") {
        None => {
            root.insert("version".to_owned(), json!(1));
        }
        Some(version) if version == &json!(1) => {}
        Some(_) => return Err(invalid("unsupported Cursor hooks.json version")),
    }
    let events = root
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| invalid("Cursor hooks must be an object"))?;
    let startup = events
        .entry("sessionStart")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| invalid("Cursor sessionStart hooks must be an array"))?;
    let desired = json!({
        "command": CURSOR_HOOK_COMMAND,
        "timeout": 3,
    });
    let mut managed = startup.iter_mut().filter(|handler| {
        handler
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|cmd| cmd.contains(CURSOR_HOOK_MARKER))
    });
    let existing = managed.next();
    if managed.next().is_some() {
        return Err(invalid("multiple Teatime hooks in Cursor hooks.json"));
    }
    let previous = existing.as_deref().map(serde_json::to_vec).transpose()?;
    let report = FileReport::new(
        path,
        previous.as_deref(),
        &serde_json::to_vec(&desired)?,
        check,
    );
    if let Some(existing) = existing {
        *existing = desired;
    } else {
        startup.push(desired);
    }
    Ok((document, report))
}
