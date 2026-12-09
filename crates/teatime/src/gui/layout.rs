use std::{
    collections::BTreeSet,
    io,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use teatime_protocol::{MAX_SESSIONS, Name, invalid};

use crate::storage::{self, Paths};

pub const MAX_WINDOWS: usize = 6;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct Session {
    pub name: String,
    #[serde(default)]
    pub host: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pane {
    Terminal(Session),
    Split {
        axis: Axis,
        share: f32,
        first: Box<Pane>,
        second: Box<Pane>,
    },
}

impl Pane {
    pub fn first(&self) -> &Session {
        match self {
            Self::Terminal(session) => session,
            Self::Split { first, .. } => first.first(),
        }
    }

    pub fn contains(&self, session: &Session) -> bool {
        match self {
            Self::Terminal(candidate) => session == candidate,
            Self::Split { first, second, .. } => {
                first.contains(session) || second.contains(session)
            }
        }
    }

    pub fn split(&mut self, current: &Session, created: Session, axis: Axis) -> bool {
        match self {
            Self::Terminal(session) if session == current => {
                *self = Self::Split {
                    axis,
                    share: 0.5,
                    first: Box::new(Self::Terminal(session.clone())),
                    second: Box::new(Self::Terminal(created)),
                };
                true
            }
            Self::Terminal(_) => false,
            Self::Split { first, second, .. } => {
                if first.contains(current) {
                    first.split(current, created, axis)
                } else {
                    second.split(current, created, axis)
                }
            }
        }
    }

    pub fn remove(&mut self, session: &Session) -> bool {
        if let Self::Split { first, second, .. } = self {
            if matches!(first.as_ref(), Self::Terminal(candidate) if candidate == session) {
                *self = *second.clone();
                return true;
            }
            if matches!(second.as_ref(), Self::Terminal(candidate) if candidate == session) {
                *self = *first.clone();
                return true;
            }
            return first.remove(session) || second.remove(session);
        }
        false
    }

    pub fn collect<'a>(&'a self, output: &mut Vec<&'a Session>) {
        match self {
            Self::Terminal(session) => output.push(session),
            Self::Split { first, second, .. } => {
                first.collect(output);
                second.collect(output);
            }
        }
    }

    fn validate(&self, depth: usize, seen: &mut BTreeSet<Session>) -> io::Result<()> {
        match self {
            Self::Terminal(session) => {
                session.name.parse::<Name>()?;
                if session
                    .host
                    .as_deref()
                    .is_some_and(|host| !crate::config::valid_host(host))
                    || !seen.insert(session.clone())
                    || seen.len() > MAX_SESSIONS
                {
                    return Err(invalid("invalid, duplicate or excessive terminal views"));
                }
            }
            Self::Split {
                share,
                first,
                second,
                ..
            } => {
                if depth >= MAX_SESSIONS || !(0.15..=0.85).contains(share) {
                    return Err(invalid("invalid split geometry"));
                }
                first.validate(depth + 1, seen)?;
                second.validate(depth + 1, seen)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Geometry {
    pub size: [f32; 2],
    pub position: Option<[f32; 2]>,
    pub maximized: bool,
}

impl Default for Geometry {
    fn default() -> Self {
        Self {
            size: [1060.0, 700.0],
            position: None,
            maximized: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub id: u64,
    pub geometry: Geometry,
    pub active: usize,
    pub tabs: Vec<Pane>,
}

impl Window {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            geometry: Geometry::default(),
            active: 0,
            tabs: Vec::new(),
        }
    }

    pub fn add(&mut self, session: Session) {
        self.active = self.tabs.len();
        self.tabs.push(Pane::Terminal(session));
    }

    pub fn detach(&mut self, session: &Session) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if matches!(tab, Pane::Terminal(candidate) if candidate == session) {
                self.tabs.remove(self.active);
                self.active = self.active.min(self.tabs.len().saturating_sub(1));
            } else {
                tab.remove(session);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Desktop {
    version: u8,
    pub windows: Vec<Window>,
}

impl Default for Desktop {
    fn default() -> Self {
        Self {
            version: 1,
            windows: vec![Window::new(0)],
        }
    }
}

impl Desktop {
    pub fn load(paths: &Paths) -> io::Result<Option<Self>> {
        let desktop = storage::read::<Self>(&paths.desktop_file())?;
        if let Some(desktop) = &desktop {
            desktop.validate()?;
        }
        Ok(desktop)
    }

    pub fn save(&self, paths: &Paths) -> io::Result<()> {
        self.validate()?;
        storage::write(&paths.desktop_file(), self)
    }

    pub fn sessions(&self) -> Vec<&Session> {
        let mut output = Vec::new();
        for pane in self.windows.iter().flat_map(|window| &window.tabs) {
            pane.collect(&mut output);
        }
        output
    }

    fn validate(&self) -> io::Result<()> {
        if self.version != 1
            || self.windows.is_empty()
            || self.windows.len() > MAX_WINDOWS
            || self.windows[0].id != 0
        {
            return Err(invalid("invalid desktop state version or window count"));
        }
        let mut windows = BTreeSet::new();
        let mut panes = BTreeSet::new();
        for window in &self.windows {
            let geometry = &window.geometry;
            if !windows.insert(window.id)
                || window.active > window.tabs.len().saturating_sub(1)
                || !geometry
                    .size
                    .iter()
                    .all(|size| (100.0..=16384.0).contains(size))
                || !geometry
                    .position
                    .iter()
                    .flatten()
                    .all(|position| position.is_finite())
            {
                return Err(invalid("invalid window geometry or active tab"));
            }
            for tab in &window.tabs {
                tab.validate(0, &mut panes)?;
            }
        }
        Ok(())
    }
}

pub fn new_session(host: Option<String>, serial: u64) -> Session {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    Session {
        name: format!(
            "shell-{:x}-{:x}-{serial:x}",
            elapsed.as_millis(),
            std::process::id()
        ),
        host,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{Config, Toolbar},
        storage::tests::Temp,
    };

    #[test]
    fn toolbar_changes_preserve_split_and_attachment_identity() {
        let temp = Temp::new();
        let paths = temp.paths();
        let mut desktop = Desktop::default();
        let local = new_session(None, 1);
        let remote = new_session(Some("workstation".into()), 2);
        desktop.windows[0].add(local.clone());
        assert!(desktop.windows[0].tabs[0].split(&local, remote.clone(), Axis::Horizontal));
        desktop.save(&paths).unwrap();
        let mut config = Config::default();
        for toolbar in [
            Toolbar::Right,
            Toolbar::Below,
            Toolbar::Left,
            Toolbar::Above,
        ] {
            let previous = config.clone();
            config.appearance.toolbar = toolbar;
            config.save(&paths, &previous).unwrap();
            assert_eq!(Desktop::load(&paths).unwrap(), Some(desktop.clone()));
        }
        desktop.windows[0].detach(&local);
        assert_eq!(desktop.sessions(), vec![&remote]);
    }
}
