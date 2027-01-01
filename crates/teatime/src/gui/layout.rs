use std::{collections::BTreeSet, io, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use teatime_protocol::{MAX_SESSIONS, Name, invalid};

use crate::{
    action::{Direction, TabMoveDirection},
    storage,
};

pub const MAX_WINDOWS: usize = 6;
pub const RESIZE_STEP: f32 = 0.05;
const DESKTOP_VERSION: u8 = 2;

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct Session {
    pub name: String,
    #[serde(default)]
    pub host: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Bounds {
    pub const UNIT: Self = Self {
        x: 0.0,
        y: 0.0,
        w: 1.0,
        h: 1.0,
    };

    fn right(self) -> f32 {
        self.x + self.w
    }

    fn bottom(self) -> f32 {
        self.y + self.h
    }

    fn center_x(self) -> f32 {
        self.x + self.w * 0.5
    }

    fn center_y(self) -> f32 {
        self.y + self.h * 0.5
    }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Placement {
    Swap,
    Edge(Direction),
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

    pub fn count(&self) -> usize {
        match self {
            Self::Terminal(_) => 1,
            Self::Split { first, second, .. } => first.count() + second.count(),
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

    pub fn rename_session(&mut self, old: &Session, new: &Session) -> bool {
        match self {
            Self::Terminal(session) if session == old => {
                *session = new.clone();
                true
            }
            Self::Terminal(_) => false,
            Self::Split { first, second, .. } => {
                first.rename_session(old, new) | second.rename_session(old, new)
            }
        }
    }

    pub fn rects(&self, bounds: Bounds, output: &mut Vec<(Session, Bounds)>) {
        match self {
            Self::Terminal(session) => output.push((session.clone(), bounds)),
            Self::Split {
                axis,
                share,
                first,
                second,
            } => {
                let (front, back) = match axis {
                    Axis::Horizontal => {
                        let w1 = bounds.w * *share;
                        (
                            Bounds {
                                x: bounds.x,
                                y: bounds.y,
                                w: w1,
                                h: bounds.h,
                            },
                            Bounds {
                                x: bounds.x + w1,
                                y: bounds.y,
                                w: bounds.w - w1,
                                h: bounds.h,
                            },
                        )
                    }
                    Axis::Vertical => {
                        let h1 = bounds.h * *share;
                        (
                            Bounds {
                                x: bounds.x,
                                y: bounds.y,
                                w: bounds.w,
                                h: h1,
                            },
                            Bounds {
                                x: bounds.x,
                                y: bounds.y + h1,
                                w: bounds.w,
                                h: bounds.h - h1,
                            },
                        )
                    }
                };
                first.rects(front, output);
                second.rects(back, output);
            }
        }
    }

    pub fn neighbor(&self, current: &Session, direction: Direction) -> Option<Session> {
        let mut leaves = Vec::new();
        self.rects(Bounds::UNIT, &mut leaves);
        let (_, cur) = leaves.iter().find(|(s, _)| s == current)?;
        const EPS: f32 = 1e-4;
        let mut best: Option<(Session, (f32, f32, f32))> = None;
        for (candidate, rect) in &leaves {
            if candidate == current {
                continue;
            }
            let (primary_gap, perp_overlap, perp_dist) = match direction {
                Direction::Left if rect.right() <= cur.x + EPS => (
                    (cur.x - rect.right()).max(0.0),
                    (cur.bottom().min(rect.bottom()) - cur.y.max(rect.y)).max(0.0),
                    (cur.center_y() - rect.center_y()).abs(),
                ),
                Direction::Right if rect.x >= cur.right() - EPS => (
                    (rect.x - cur.right()).max(0.0),
                    (cur.bottom().min(rect.bottom()) - cur.y.max(rect.y)).max(0.0),
                    (cur.center_y() - rect.center_y()).abs(),
                ),
                Direction::Up if rect.bottom() <= cur.y + EPS => (
                    (cur.y - rect.bottom()).max(0.0),
                    (cur.right().min(rect.right()) - cur.x.max(rect.x)).max(0.0),
                    (cur.center_x() - rect.center_x()).abs(),
                ),
                Direction::Down if rect.y >= cur.bottom() - EPS => (
                    (rect.y - cur.bottom()).max(0.0),
                    (cur.right().min(rect.right()) - cur.x.max(rect.x)).max(0.0),
                    (cur.center_x() - rect.center_x()).abs(),
                ),
                _ => continue,
            };
            // Prefer overlapping adjacent panes, then smallest primary gap, then closest center.
            let no_overlap = if perp_overlap > EPS { 0.0 } else { 1.0 };
            let score = (no_overlap, primary_gap, perp_dist);
            if best
                .as_ref()
                .is_none_or(|(_, best_score)| score < *best_score)
            {
                best = Some((candidate.clone(), score));
            }
        }
        best.map(|(session, _)| session)
    }

    pub fn focus_next(&self, current: &Session) -> Option<Session> {
        let mut leaves = Vec::new();
        self.collect(&mut leaves);
        if leaves.len() <= 1 {
            return None;
        }
        let pos = leaves.iter().position(|s| *s == current)?;
        Some(leaves[(pos + 1) % leaves.len()].clone())
    }

    pub fn focus_previous(&self, current: &Session) -> Option<Session> {
        let mut leaves = Vec::new();
        self.collect(&mut leaves);
        if leaves.len() <= 1 {
            return None;
        }
        let pos = leaves.iter().position(|s| *s == current)?;
        Some(leaves[(pos + leaves.len() - 1) % leaves.len()].clone())
    }

    /// Chooses the split axis along the longer side of `current` given the container dimensions
    /// (horizontal split into left/right panes when width >= height, vertical split otherwise).
    pub fn auto_split_axis(&self, current: &Session, width: f32, height: f32) -> Axis {
        let mut leaves = Vec::new();
        self.rects(
            Bounds {
                x: 0.0,
                y: 0.0,
                w: width.max(1.0),
                h: height.max(1.0),
            },
            &mut leaves,
        );
        if let Some((_, rect)) = leaves.iter().find(|(s, _)| s == current) {
            if rect.w >= rect.h {
                Axis::Horizontal
            } else {
                Axis::Vertical
            }
        } else if width >= height {
            Axis::Horizontal
        } else {
            Axis::Vertical
        }
    }

    /// Moves the nearest enclosing split divider matching `direction`'s axis by `step`
    /// (Terminator-style: Right/Left moves the enclosing vertical divider; Down/Up moves
    /// the enclosing horizontal divider), clamped to `[0.15, 0.85]`.
    pub fn resize(&mut self, current: &Session, direction: Direction, step: f32) -> bool {
        let step = step.abs();
        let (target_axis, delta) = match direction {
            Direction::Left => (Axis::Horizontal, -step),
            Direction::Right => (Axis::Horizontal, step),
            Direction::Up => (Axis::Vertical, -step),
            Direction::Down => (Axis::Vertical, step),
        };
        self.resize_inner(current, target_axis, delta)
            .unwrap_or(false)
    }

    fn resize_inner(&mut self, current: &Session, target_axis: Axis, delta: f32) -> Option<bool> {
        match self {
            Self::Terminal(_) => None,
            Self::Split {
                axis,
                share,
                first,
                second,
            } => {
                if first.contains(current) {
                    if let Some(changed) = first.resize_inner(current, target_axis, delta) {
                        return Some(changed);
                    }
                } else if second.contains(current) {
                    if let Some(changed) = second.resize_inner(current, target_axis, delta) {
                        return Some(changed);
                    }
                } else {
                    return None;
                }
                if *axis == target_axis {
                    let updated = (*share + delta).clamp(0.15, 0.85);
                    let changed = (updated - *share).abs() > f32::EPSILON;
                    *share = updated;
                    Some(changed)
                } else {
                    None
                }
            }
        }
    }

    pub fn go_to(&self, one_based_index: usize) -> Option<Session> {
        let index = one_based_index.checked_sub(1)?;
        let mut leaves = Vec::new();
        self.collect(&mut leaves);
        leaves.get(index).map(|s| (*s).clone())
    }

    /// Equalizes split ratios proportionally to subtree weights along each split axis.
    pub fn balance(&mut self) {
        if let Self::Split {
            axis,
            share,
            first,
            second,
        } = self
        {
            first.balance();
            second.balance();
            let left = first.axis_weight(*axis) as f32;
            let right = second.axis_weight(*axis) as f32;
            *share = (left / (left + right)).clamp(0.15, 0.85);
        }
    }

    fn axis_weight(&self, axis: Axis) -> usize {
        match self {
            Self::Terminal(_) => 1,
            Self::Split {
                axis: split_axis,
                first,
                second,
                ..
            } => {
                if *split_axis == axis {
                    first.axis_weight(axis) + second.axis_weight(axis)
                } else {
                    1
                }
            }
        }
    }

    pub fn move_direction(&mut self, current: &Session, direction: Direction) -> Option<Session> {
        let target = self.neighbor(current, direction)?;
        if self.swap_sessions(current, &target) {
            Some(target)
        } else {
            None
        }
    }

    /// Compute a prospective desktop layout without detaching either view.
    pub(super) fn drop_candidate(
        &self,
        source: &Session,
        target: &Session,
        placement: Placement,
    ) -> Option<Self> {
        if source == target {
            return None;
        }
        let mut candidate = self.clone();
        let changed = match placement {
            Placement::Swap => candidate.swap_sessions(source, target),
            Placement::Edge(direction) => {
                let axis = match direction {
                    Direction::Left | Direction::Right => Axis::Horizontal,
                    Direction::Up | Direction::Down => Axis::Vertical,
                };
                // Removing a leaf may promote an entire subtree. Find the
                // target by identity again in that collapsed tree.
                if !candidate.remove(source) || !candidate.split(target, source.clone(), axis) {
                    return None;
                }
                if matches!(direction, Direction::Left | Direction::Up) {
                    candidate.swap_inner(source, target);
                }
                candidate != *self
            }
        };
        if !changed {
            return None;
        }
        candidate.validate(0, &mut BTreeSet::new()).ok()?;
        Some(candidate)
    }

    fn swap_sessions(&mut self, a: &Session, b: &Session) -> bool {
        if a == b || !self.contains(a) || !self.contains(b) {
            return false;
        }
        self.swap_inner(a, b);
        true
    }

    fn swap_inner(&mut self, a: &Session, b: &Session) {
        match self {
            Self::Terminal(session) => {
                if session == a {
                    *session = b.clone();
                } else if session == b {
                    *session = a.clone();
                }
            }
            Self::Split { first, second, .. } => {
                first.swap_inner(a, b);
                second.swap_inner(a, b);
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
                    .is_some_and(|host| !crate::config::valid_remote_endpoint(host))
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
pub struct Tab {
    #[serde(default)]
    pub title: Option<String>,
    pub root: Pane,
    #[serde(default)]
    pub zoomed: Option<Session>,
}

impl Tab {
    pub fn new(session: Session) -> Self {
        Self {
            title: None,
            root: Pane::Terminal(session),
            zoomed: None,
        }
    }

    pub fn display_title(&self, index: usize) -> String {
        let base = if let Some(title) = self.title.as_deref().filter(|t| !t.trim().is_empty()) {
            title.to_owned()
        } else {
            let session = self.root.first();
            if session.name.starts_with("shell-") {
                format!("Shell {}", index + 1)
            } else {
                session.name.clone()
            }
        };
        let mut leaves = Vec::new();
        self.root.collect(&mut leaves);
        let has_local = leaves.iter().any(|s| s.host.is_none());
        let remote_hosts: BTreeSet<&str> =
            leaves.iter().filter_map(|s| s.host.as_deref()).collect();
        let suffix = match (has_local, remote_hosts.len()) {
            (true, 0) => "",
            (false, 1) => " · SSH",
            _ => " · Mixed",
        };
        if self.zoomed.is_some() {
            format!("{base}{suffix} [Z]")
        } else {
            format!("{base}{suffix}")
        }
    }

    pub fn toggle_zoom(&mut self, current: &Session) -> bool {
        if self.root.count() <= 1 || !self.root.contains(current) {
            self.zoomed = None;
            return false;
        }
        if self.zoomed.as_ref() == Some(current) {
            self.zoomed = None;
            false
        } else {
            self.zoomed = Some(current.clone());
            true
        }
    }

    pub fn rename_session(&mut self, old: &Session, new: &Session) -> bool {
        let changed = self.root.rename_session(old, new);
        if self.zoomed.as_ref() == Some(old) {
            self.zoomed = Some(new.clone());
        }
        changed
    }

    fn validate(&self, seen: &mut BTreeSet<Session>) -> io::Result<()> {
        if let Some(title) = &self.title
            && (title.len() > 64 || title.chars().any(char::is_control))
        {
            return Err(invalid("invalid tab title"));
        }
        self.root.validate(0, seen)?;
        if let Some(zoomed) = &self.zoomed
            && !self.root.contains(zoomed)
        {
            return Err(invalid("zoomed session missing from tab"));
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
    pub tabs: Vec<Tab>,
    #[serde(skip)]
    last_active_tab: Option<usize>,
    #[serde(default = "default_true")]
    pub sidebar_visible: bool,
}

impl Window {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            geometry: Geometry::default(),
            active: 0,
            tabs: Vec::new(),
            last_active_tab: None,
            sidebar_visible: false,
        }
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    pub fn add(&mut self, session: Session) {
        let index = self.tabs.len();
        self.tabs.push(Tab::new(session));
        self.select_tab(index);
    }

    pub fn clear_tabs(&mut self) {
        self.tabs.clear();
        self.active = 0;
        self.last_active_tab = None;
    }

    pub fn detach(&mut self, session: &Session) {
        self.remove_session(session);
    }

    pub fn remove_session(&mut self, session: &Session) -> bool {
        let Some(tab_idx) = self.tabs.iter().position(|tab| tab.root.contains(session)) else {
            return false;
        };
        if matches!(&self.tabs[tab_idx].root, Pane::Terminal(candidate) if candidate == session) {
            self.remove_tab(tab_idx);
        } else {
            let tab = &mut self.tabs[tab_idx];
            if tab.zoomed.as_ref() == Some(session) {
                tab.zoomed = None;
            }
            tab.root.remove(session);
            if tab.root.count() <= 1 {
                tab.zoomed = None;
            }
        }
        true
    }

    pub fn remove_tab(&mut self, index: usize) -> Option<Tab> {
        if index >= self.tabs.len() {
            return None;
        }
        let tab = self.tabs.remove(index);
        self.active = if index < self.active {
            self.active - 1
        } else {
            self.active.min(self.tabs.len().saturating_sub(1))
        };
        self.last_active_tab = self
            .last_active_tab
            .filter(|&last| last != index)
            .map(|last| last - usize::from(index < last))
            .filter(|&last| last != self.active);
        Some(tab)
    }

    pub fn close_active_tab(&mut self) -> Vec<Session> {
        let Some(tab) = self.remove_tab(self.active) else {
            return Vec::new();
        };
        let mut sessions = Vec::new();
        tab.root.collect(&mut sessions);
        sessions.into_iter().cloned().collect()
    }

    pub fn select_tab(&mut self, index: usize) -> bool {
        if index >= self.tabs.len() {
            return false;
        }
        if index != self.active {
            self.last_active_tab = Some(self.active);
            self.active = index;
        }
        true
    }

    pub fn select_last_tab(&mut self) {
        if let Some(index) = self.last_active_tab {
            self.select_tab(index);
        }
    }

    pub fn next_tab(&mut self) {
        if !self.tabs.is_empty() {
            self.select_tab((self.active + 1) % self.tabs.len());
        }
    }

    pub fn previous_tab(&mut self) {
        if !self.tabs.is_empty() {
            self.select_tab((self.active + self.tabs.len() - 1) % self.tabs.len());
        }
    }

    pub fn move_active_tab(&mut self, direction: TabMoveDirection) -> bool {
        if self.tabs.len() <= 1 || self.active >= self.tabs.len() {
            return false;
        }
        let destination = match direction {
            TabMoveDirection::Left if self.active > 0 => self.active - 1,
            TabMoveDirection::Right if self.active + 1 < self.tabs.len() => self.active + 1,
            _ => return false,
        };
        self.tabs.swap(self.active, destination);
        if self.last_active_tab == Some(destination) {
            self.last_active_tab = Some(self.active);
        }
        self.active = destination;
        true
    }

    pub fn rename_active_tab(&mut self, title: Option<String>) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.title = title.and_then(|t| {
                let trimmed = t.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            });
        }
    }

    pub fn move_pane_to_new_tab(&mut self, session: &Session) -> bool {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return false;
        };
        if tab.root.count() <= 1 || !tab.root.contains(session) {
            return false;
        }
        if tab.zoomed.as_ref() == Some(session) {
            tab.zoomed = None;
        }
        if !tab.root.remove(session) {
            return false;
        }
        if tab.root.count() <= 1 {
            tab.zoomed = None;
        }
        self.add(session.clone());
        true
    }

    pub fn rename_session(&mut self, old: &Session, new: &Session) -> bool {
        let mut changed = false;
        for tab in &mut self.tabs {
            changed |= tab.rename_session(old, new);
        }
        changed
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
            version: DESKTOP_VERSION,
            windows: vec![Window::new(0)],
        }
    }
}

impl Desktop {
    pub fn load(path: &Path) -> io::Result<Option<Self>> {
        let Some(mut value) = storage::read::<Value>(path)? else {
            return Ok(None);
        };
        let object = value
            .as_object_mut()
            .ok_or_else(|| invalid("desktop state must be a JSON object"))?;
        let version = object
            .get("version")
            .and_then(Value::as_u64)
            .ok_or_else(|| invalid("invalid desktop state version"))?;
        if version == 1 {
            migrate_desktop_v1(object)?;
        } else if version != u64::from(DESKTOP_VERSION) {
            return Err(invalid("unsupported desktop state version"));
        }
        let desktop: Self = serde_json::from_value(value)?;
        desktop.validate()?;
        Ok(Some(desktop))
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        self.validate()?;
        storage::write(path, self)
    }

    pub fn sessions(&self) -> Vec<&Session> {
        let mut output = Vec::new();
        for tab in self.windows.iter().flat_map(|window| &window.tabs) {
            tab.root.collect(&mut output);
        }
        output
    }

    pub fn next_shell_session(&self, host: Option<String>) -> Session {
        let existing: BTreeSet<&str> = self
            .sessions()
            .into_iter()
            .filter(|session| session.host == host)
            .map(|session| session.name.as_str())
            .collect();
        for n in 1..=(MAX_SESSIONS * 2 + 1) {
            let name = format!("shell-{n}");
            if !existing.contains(name.as_str()) {
                return Session { name, host };
            }
        }
        Session {
            name: "shell-1".into(),
            host,
        }
    }

    pub fn rename_session(&mut self, old: &Session, new: &Session) -> bool {
        let mut changed = false;
        for window in &mut self.windows {
            changed |= window.rename_session(old, new);
        }
        changed
    }

    fn validate(&self) -> io::Result<()> {
        if self.version != DESKTOP_VERSION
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
                tab.validate(&mut panes)?;
            }
        }
        Ok(())
    }
}

fn migrate_desktop_v1(object: &mut serde_json::Map<String, Value>) -> io::Result<()> {
    let windows = object
        .get_mut("windows")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| invalid("invalid version 1 desktop windows"))?;
    for window in windows {
        let win = window
            .as_object_mut()
            .ok_or_else(|| invalid("invalid version 1 desktop window"))?;
        win.entry("sidebar_visible".to_owned())
            .or_insert(Value::Bool(true));
        if let Some(tabs) = win.get_mut("tabs").and_then(Value::as_array_mut) {
            for tab in tabs.iter_mut() {
                let pane = std::mem::replace(tab, Value::Null);
                *tab = serde_json::json!({
                    "title": null,
                    "root": pane,
                    "zoomed": null
                });
            }
        }
    }
    object.insert("version".into(), DESKTOP_VERSION.into());
    Ok(())
}

#[cfg(test)]
pub fn new_session(host: Option<String>, serial: u64) -> Session {
    Session {
        name: format!("shell-{}", serial.max(1)),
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

    fn sess(name: &str) -> Session {
        Session {
            name: name.into(),
            host: None,
        }
    }

    #[test]
    fn drag_preserves_hosts_and_surviving_ratios_on_every_edge() {
        let a = sess("dev");
        let b = Session {
            host: Some("example.org".into()),
            ..a.clone()
        };
        let c = sess("logs");
        let leaf = |s: &Session| Pane::Terminal(s.clone());
        let pair = |axis, share, first, second| Pane::Split {
            axis,
            share,
            first: Box::new(first),
            second: Box::new(second),
        };
        let tree = pair(
            Axis::Horizontal,
            0.3,
            leaf(&a),
            pair(Axis::Vertical, 0.65, leaf(&b), leaf(&c)),
        );
        let swapped = tree.drop_candidate(&a, &b, Placement::Swap).unwrap();
        assert_eq!(
            swapped,
            pair(
                Axis::Horizontal,
                0.3,
                leaf(&b),
                pair(Axis::Vertical, 0.65, leaf(&a), leaf(&c))
            )
        );
        assert_eq!(
            swapped.drop_candidate(&b, &a, Placement::Swap),
            Some(tree.clone())
        );
        let mut desktop = Desktop::default();
        desktop.windows[0].add(a.clone());
        let temp = Temp::new();
        let file = temp.paths().desktop_file();
        for (edge, axis, first, second) in [
            (Direction::Left, Axis::Horizontal, &a, &b),
            (Direction::Right, Axis::Horizontal, &b, &a),
            (Direction::Up, Axis::Vertical, &a, &b),
            (Direction::Down, Axis::Vertical, &b, &a),
        ] {
            let moved = tree.drop_candidate(&a, &b, Placement::Edge(edge)).unwrap();
            assert_eq!(
                moved,
                pair(
                    Axis::Vertical,
                    0.65,
                    pair(axis, 0.5, leaf(first), leaf(second)),
                    leaf(&c)
                )
            );
            desktop.windows[0].tabs[0].root = moved;
            desktop.save(&file).unwrap();
            assert_eq!(Desktop::load(&file).unwrap().as_ref(), Some(&desktop));
        }
    }

    #[test]
    fn sibling_drops_reject_noops_missing_and_duplicate_views() {
        let a = sess("a");
        let b = sess("b");
        let mut pair = Pane::Terminal(a.clone());
        assert!(pair.split(&a, b.clone(), Axis::Horizontal));
        assert!(
            pair.drop_candidate(&a, &b, Placement::Edge(Direction::Left))
                .is_none()
        );
        assert_eq!(
            pair.drop_candidate(&a, &b, Placement::Edge(Direction::Right)),
            pair.drop_candidate(&a, &b, Placement::Swap)
        );
        let mut duplicate = pair.clone();
        assert!(duplicate.split(&b, a.clone(), Axis::Vertical));
        for operation in [Placement::Swap, Placement::Edge(Direction::Down)] {
            assert!(duplicate.drop_candidate(&a, &b, operation).is_none());
            assert!(pair.drop_candidate(&a, &a, operation).is_none());
            assert!(
                pair.drop_candidate(&a, &sess("missing"), operation)
                    .is_none()
            );
            assert!(
                pair.drop_candidate(&sess("missing"), &a, operation)
                    .is_none()
            );
        }
        let mut unequal = pair.clone();
        assert!(unequal.resize(&a, Direction::Right, RESIZE_STEP));
        assert_eq!(
            unequal.drop_candidate(&a, &b, Placement::Edge(Direction::Left)),
            Some(pair)
        );
    }

    #[test]
    fn toolbar_changes_preserve_split_and_attachment_identity() {
        let temp = Temp::new();
        let paths = temp.paths();
        let mut desktop = Desktop::default();
        let local = new_session(None, 1);
        let remote = new_session(Some("workstation".into()), 2);
        desktop.windows[0].add(local.clone());
        assert!(
            desktop.windows[0].tabs[0]
                .root
                .split(&local, remote.clone(), Axis::Horizontal)
        );
        assert!(
            desktop.windows[0].tabs[0]
                .display_title(0)
                .contains("Mixed")
        );
        desktop.save(&paths.desktop_file()).unwrap();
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
            assert_eq!(
                Desktop::load(&paths.desktop_file()).unwrap(),
                Some(desktop.clone())
            );
        }
        desktop.windows[0].detach(&local);
        assert_eq!(desktop.sessions(), vec![&remote]);
    }

    #[test]
    fn pane_focus_move_balance_zoom_and_move_to_new_tab() {
        let mut win = Window::new(0);
        let a = sess("a");
        let b = sess("b");
        let c = sess("c");
        win.add(a.clone());
        assert!(win.tabs[0].root.split(&a, b.clone(), Axis::Horizontal));
        assert!(win.tabs[0].root.split(&b, c.clone(), Axis::Horizontal));

        // 3 horizontal panes: balance should yield ~1/3, 1/3, 1/3.
        win.tabs[0].root.balance();
        let mut rects = Vec::new();
        win.tabs[0].root.rects(Bounds::UNIT, &mut rects);
        for (_, r) in &rects {
            assert!((r.w - 1.0 / 3.0).abs() < 0.02, "unbalanced width: {}", r.w);
        }

        // Directional navigation and focus_next/focus_previous/go_to.
        assert_eq!(
            win.tabs[0].root.neighbor(&a, Direction::Right),
            Some(b.clone())
        );
        assert_eq!(
            win.tabs[0].root.neighbor(&b, Direction::Left),
            Some(a.clone())
        );
        assert_eq!(
            win.tabs[0].root.neighbor(&b, Direction::Right),
            Some(c.clone())
        );
        assert_eq!(win.tabs[0].root.neighbor(&a, Direction::Left), None);
        assert_eq!(win.tabs[0].root.focus_next(&c), Some(a.clone()));
        assert_eq!(win.tabs[0].root.focus_previous(&a), Some(c.clone()));
        assert_eq!(win.tabs[0].root.focus_previous(&b), Some(a.clone()));
        assert_eq!(win.tabs[0].root.go_to(2), Some(b.clone()));

        // Move swaps panes directionally.
        assert_eq!(
            win.tabs[0].root.move_direction(&a, Direction::Right),
            Some(b.clone())
        );
        assert_eq!(win.tabs[0].root.go_to(1), Some(b.clone()));
        assert_eq!(win.tabs[0].root.go_to(2), Some(a.clone()));

        // Zoom toggle and move_pane_to_new_tab.
        assert!(win.tabs[0].toggle_zoom(&a));
        assert_eq!(win.tabs[0].zoomed, Some(a.clone()));
        assert!(win.move_pane_to_new_tab(&a));
        assert_eq!(win.tabs.len(), 2);
        assert_eq!(win.active, 1);
        assert_eq!(win.tabs[0].zoomed, None);

        // Rename, tab navigation, and close_active_tab.
        win.rename_active_tab(Some("logs".into()));
        assert_eq!(win.tabs[1].display_title(1), "logs");
        win.previous_tab();
        assert_eq!(win.active, 0);
        win.next_tab();
        assert_eq!(win.active, 1);
        let closed = win.close_active_tab();
        assert_eq!(closed, vec![a]);
        assert_eq!(win.tabs.len(), 1);
    }

    #[test]
    fn migrates_v1_desktop_state_losslessly() {
        let temp = Temp::new();
        let paths = temp.paths();
        storage::write(
            &paths.desktop_file(),
            &serde_json::json!({
                "version": 1,
                "windows": [{
                    "id": 0,
                    "geometry": { "size": [1000.0, 700.0], "position": null, "maximized": false },
                    "active": 0,
                    "tabs": [
                        { "terminal": { "name": "dev", "host": null } }
                    ]
                }]
            }),
        )
        .unwrap();
        let loaded = Desktop::load(&paths.desktop_file()).unwrap().unwrap();
        assert_eq!(loaded.version, DESKTOP_VERSION);
        assert_eq!(loaded.windows[0].tabs.len(), 1);
        assert_eq!(loaded.windows[0].tabs[0].root.first().name, "dev");
        assert!(loaded.windows[0].sidebar_visible);
    }

    #[test]
    fn pane_resize_auto_split_and_tab_move() {
        let mut win = Window::new(0);
        let a = sess("a");
        let b = sess("b");
        let c = sess("c");
        win.add(a.clone());

        // Single pane cannot be resized.
        assert!(!win.tabs[0].root.resize(&a, Direction::Right, RESIZE_STEP));

        // Wide container -> auto split chooses Horizontal (left/right).
        assert_eq!(
            win.tabs[0].root.auto_split_axis(&a, 1060.0, 700.0),
            Axis::Horizontal
        );
        // Tall container -> auto split chooses Vertical (top/bottom).
        assert_eq!(
            win.tabs[0].root.auto_split_axis(&a, 500.0, 800.0),
            Axis::Vertical
        );

        // Split A | B horizontally, then check nested auto split:
        // In a 1000x700 canvas, B is 500x700 (taller than wide) -> Vertical!
        assert!(win.tabs[0].root.split(&a, b.clone(), Axis::Horizontal));
        assert_eq!(
            win.tabs[0].root.auto_split_axis(&b, 1000.0, 700.0),
            Axis::Vertical
        );
        assert!(win.tabs[0].root.split(&b, c.clone(), Axis::Vertical));

        // Focused on B inside A | (B / C):
        // Down moves the inner horizontal divider (B / C); Left skips B / C and moves A | (B / C).
        assert!(win.tabs[0].root.resize(&b, Direction::Down, RESIZE_STEP));
        assert!(win.tabs[0].root.resize(&b, Direction::Left, RESIZE_STEP));
        match &win.tabs[0].root {
            Pane::Split {
                axis: Axis::Horizontal,
                share: outer_share,
                second,
                ..
            } => {
                assert!((*outer_share - 0.45).abs() < 1e-4);
                match second.as_ref() {
                    Pane::Split {
                        axis: Axis::Vertical,
                        share: inner_share,
                        ..
                    } => assert!((*inner_share - 0.55).abs() < 1e-4),
                    other => panic!("expected inner vertical split, got {other:?}"),
                }
            }
            other => panic!("expected outer horizontal split, got {other:?}"),
        }

        // Clamping at 0.15 / 0.85 preserves valid geometry invariants.
        for _ in 0..20 {
            win.tabs[0].root.resize(&b, Direction::Right, RESIZE_STEP);
        }
        assert!(!win.tabs[0].root.resize(&b, Direction::Right, RESIZE_STEP));
        match &win.tabs[0].root {
            Pane::Split { share, .. } => assert!((*share - 0.85).abs() < 1e-4),
            _ => unreachable!(),
        }

        // Tab reordering left/right with boundary no-ops.
        let t2 = sess("t2");
        let t3 = sess("t3");
        win.add(t2.clone());
        win.add(t3.clone());
        assert_eq!(win.active, 2);
        assert!(!win.move_active_tab(TabMoveDirection::Right));
        assert!(win.move_active_tab(TabMoveDirection::Left));
        assert_eq!(win.active, 1);
        assert_eq!(win.tabs[1].root.first(), &t3);
        assert_eq!(win.tabs[2].root.first(), &t2);
        assert!(win.move_active_tab(TabMoveDirection::Left));
        assert_eq!(win.active, 0);
        assert_eq!(win.tabs[0].root.first(), &t3);
        assert!(!win.move_active_tab(TabMoveDirection::Left));
        assert!(win.move_active_tab(TabMoveDirection::Right));
        assert_eq!(win.active, 1);
    }

    #[test]
    fn last_tab_tracks_selection_through_reorder_and_removal() {
        let mut window = Window::new(0);
        let a = sess("a");
        let b = sess("b");
        let c = sess("c");
        window.add(a.clone());
        window.select_last_tab();
        assert_eq!(window.active, 0);
        window.add(b.clone());
        window.add(c.clone());
        window.add(sess("d"));
        assert!(window.select_tab(2));

        assert!(window.select_tab(0));
        assert!(window.select_tab(0));
        window.select_last_tab();
        assert_eq!(window.tabs[window.active].root.first(), &c);
        window.select_last_tab();
        assert_eq!(window.tabs[window.active].root.first(), &a);

        // Move the active tab across the remembered tab, then remove a tab
        // before both. History follows the tabs as their indices change.
        assert!(window.move_active_tab(TabMoveDirection::Right));
        assert!(window.move_active_tab(TabMoveDirection::Right));
        assert!(window.remove_session(&b));
        window.select_last_tab();
        assert_eq!(window.tabs[window.active].root.first(), &c);

        // Closing the remembered tab leaves no target, even after its position
        // has been reused by a different tab.
        assert!(window.remove_tab(1).is_some());
        window.select_last_tab();
        assert_eq!(window.active, 0);
        assert_eq!(window.tabs[0].root.first(), &c);

        window.next_tab();
        window.previous_tab();
        window.select_last_tab();
        assert_eq!(window.active, 1);
        window.clear_tabs();
        window.add(c);
        window.select_last_tab();
        assert_eq!(window.active, 0);
    }

    #[test]
    fn remove_session_closes_panes_and_background_tabs_cleanly() {
        let mut win = Window::new(0);
        let a = sess("a");
        let b = sess("b");
        let c = sess("c");
        let d = sess("d");

        win.add(a.clone());
        assert!(win.tabs[0].root.split(&a, b.clone(), Axis::Horizontal));
        assert!(win.tabs[0].toggle_zoom(&b));
        win.add(c.clone());
        win.add(d.clone());
        // Active tab is tab 2 (d); tab 0 has zoomed split (a | b), tab 1 has (c).
        assert_eq!(win.active, 2);

        // Removing a zoomed pane in a background tab unzooms and leaves its sibling.
        assert!(win.remove_session(&b));
        assert_eq!(win.active, 2);
        assert_eq!(win.tabs.len(), 3);
        assert_eq!(win.tabs[0].zoomed, None);
        assert!(matches!(&win.tabs[0].root, Pane::Terminal(s) if s == &a));

        // Removing a background tab before `active` shifts `active` so the user stays on `d`.
        assert!(win.remove_session(&c));
        assert_eq!(win.tabs.len(), 2);
        assert_eq!(win.active, 1);
        assert_eq!(win.tabs[win.active].root.first(), &d);

        // Removing the active tab clamps `active` to the remaining tab `a`.
        assert!(win.remove_session(&d));
        assert_eq!(win.tabs.len(), 1);
        assert_eq!(win.active, 0);
        assert_eq!(win.tabs[0].root.first(), &a);

        // Removing the last session empties the window cleanly.
        assert!(win.remove_session(&a));
        assert!(win.tabs.is_empty());
        assert_eq!(win.active, 0);
        assert!(!win.remove_session(&a));
    }

    #[test]
    fn next_shell_session_and_rename_preserve_splits_zoom_and_legacy_layouts() {
        let mut desktop = Desktop::default();
        let first = desktop.next_shell_session(None);
        assert_eq!(first.name, "shell-1");
        desktop.windows[0].add(first.clone());

        let second = desktop.next_shell_session(None);
        assert_eq!(second.name, "shell-2");
        assert!(
            desktop.windows[0].tabs[0]
                .root
                .split(&first, second.clone(), Axis::Horizontal)
        );
        assert!(desktop.windows[0].tabs[0].toggle_zoom(&second));

        // Remote hosts allocate independently from local shell numbers.
        let remote = desktop.next_shell_session(Some("box".into()));
        assert_eq!(remote.name, "shell-1");
        desktop.windows[0].add(remote.clone());

        // Renaming a zoomed pane updates both the split tree and zoomed pointer.
        let renamed = Session {
            name: "backend".into(),
            host: None,
        };
        assert!(desktop.rename_session(&second, &renamed));
        assert_eq!(desktop.windows[0].tabs[0].zoomed.as_ref(), Some(&renamed));
        assert!(desktop.windows[0].tabs[0].root.contains(&renamed));
        assert!(!desktop.windows[0].tabs[0].root.contains(&second));
        // Freed `shell-2` is immediately reusable for local sessions.
        assert_eq!(desktop.next_shell_session(None).name, "shell-2");

        // Legacy hex session names remain valid on save/reload.
        let legacy = Session {
            name: "shell-1a2d2f0d4a3-1d323-1".into(),
            host: None,
        };
        desktop.windows[0].add(legacy.clone());
        let dir = Temp::new();
        let file = dir.0.join("desktop.json");
        desktop.save(&file).unwrap();
        let loaded = Desktop::load(&file).unwrap().unwrap();
        assert_eq!(loaded.windows[0].tabs, desktop.windows[0].tabs);
        assert_eq!(loaded.windows[0].active, desktop.windows[0].active);
        assert_eq!(loaded.windows[0].tabs[2].display_title(2), "Shell 3");
    }
}
