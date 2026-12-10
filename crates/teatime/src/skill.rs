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
const HOOK_COMMAND: &str = "if command -v teatime >/dev/null 2>&1; then printf '%s\\n' 'Teatime CLI is available. Use the Teatime skills for session management, configuration migration, and remote host onboarding when requested.'; fi";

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
        name: "opencode",
        skills: |home| {
            absolute_env("XDG_CONFIG_HOME")
                .unwrap_or_else(|| home.join(".config"))
                .join("opencode/skills")
        },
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
        .ok_or_else(|| invalid("unknown agent; choose codex or opencode"))?;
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

fn plan_codex_hook(path: &Path, check: bool) -> io::Result<(Value, FileReport)> {
    let mut document = read_managed(path)?
        .map_or_else(
            || Ok(json!({})),
            |bytes| serde_json::from_slice::<Value>(&bytes),
        )
        .map_err(|error| invalid(format!("{}: {error}", path.display())))?;
    let root = document
        .as_object_mut()
        .ok_or_else(|| invalid("Codex hooks.json must be an object"))?;
    let events = root
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| invalid("Codex hooks must be an object"))?;
    let startup = events
        .entry("SessionStart")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| invalid("Codex SessionStart hooks must be an array"))?;
    let desired = json!({
        "type": "command",
        "command": HOOK_COMMAND,
        "timeout": 3,
        "statusMessage": HOOK_MARKER,
    });
    let mut managed = startup
        .iter_mut()
        .filter_map(|group| group.get_mut("hooks").and_then(Value::as_array_mut))
        .flatten()
        .filter(|handler| handler["statusMessage"] == HOOK_MARKER);
    let existing = managed.next();
    if managed.next().is_some() {
        return Err(invalid("multiple Teatime hooks in Codex hooks.json"));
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
        startup.push(json!({"matcher": "^startup$", "hooks": [desired]}));
    }
    Ok((document, report))
}
