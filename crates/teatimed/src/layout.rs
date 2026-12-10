use std::collections::BTreeMap;

use teatime_protocol::{
    ErrorCode, LayoutNode, MAX_PANES_PER_WINDOW, MAX_WINDOWS_PER_SESSION, Name, SessionLayout,
    SplitAxis, WindowLayout,
};

use crate::Fault;

#[derive(Clone, Debug)]
pub enum PaneNode {
    Leaf(u32),
    Split {
        axis: SplitAxis,
        share_milli: u16,
        first: Box<PaneNode>,
        second: Box<PaneNode>,
    },
}

impl PaneNode {
    pub fn contains(&self, pane_id: u32) -> bool {
        match self {
            Self::Leaf(id) => *id == pane_id,
            Self::Split { first, second, .. } => {
                first.contains(pane_id) || second.contains(pane_id)
            }
        }
    }

    pub fn first_pane(&self) -> u32 {
        match self {
            Self::Leaf(id) => *id,
            Self::Split { first, .. } => first.first_pane(),
        }
    }

    pub fn count(&self) -> usize {
        match self {
            Self::Leaf(_) => 1,
            Self::Split { first, second, .. } => first.count() + second.count(),
        }
    }

    pub fn collect(&self, out: &mut Vec<u32>) {
        match self {
            Self::Leaf(id) => out.push(*id),
            Self::Split { first, second, .. } => {
                first.collect(out);
                second.collect(out);
            }
        }
    }

    pub fn split(&mut self, target: u32, created: u32, axis: SplitAxis) -> bool {
        match self {
            Self::Leaf(id) if *id == target => {
                *self = Self::Split {
                    axis,
                    share_milli: 500,
                    first: Box::new(Self::Leaf(*id)),
                    second: Box::new(Self::Leaf(created)),
                };
                true
            }
            Self::Leaf(_) => false,
            Self::Split { first, second, .. } => {
                if first.contains(target) {
                    first.split(target, created, axis)
                } else {
                    second.split(target, created, axis)
                }
            }
        }
    }

    pub fn remove(&mut self, pane_id: u32) -> bool {
        if let Self::Split { first, second, .. } = self {
            if matches!(first.as_ref(), Self::Leaf(id) if *id == pane_id) {
                *self = *second.clone();
                return true;
            }
            if matches!(second.as_ref(), Self::Leaf(id) if *id == pane_id) {
                *self = *first.clone();
                return true;
            }
            return first.remove(pane_id) || second.remove(pane_id);
        }
        false
    }

    /// Updates the split ratio for the nearest split enclosing `pane_id`.
    pub fn resize_split(&mut self, pane_id: u32, new_share: u16) -> bool {
        match self {
            Self::Leaf(_) => false,
            Self::Split {
                share_milli,
                first,
                second,
                ..
            } => {
                if matches!(first.as_ref(), Self::Leaf(id) if *id == pane_id)
                    || matches!(second.as_ref(), Self::Leaf(id) if *id == pane_id)
                {
                    *share_milli = new_share;
                    return true;
                }
                if first.contains(pane_id) {
                    if !first.resize_split(pane_id, new_share) {
                        *share_milli = new_share;
                    }
                    true
                } else if second.contains(pane_id) {
                    if !second.resize_split(pane_id, new_share) {
                        *share_milli = new_share;
                    }
                    true
                } else {
                    false
                }
            }
        }
    }

    pub fn to_protocol(&self, meta: &BTreeMap<u32, (u32, u16)>) -> LayoutNode {
        match self {
            Self::Leaf(pane_id) => {
                let (pid, attachments) = meta.get(pane_id).copied().unwrap_or((0, 0));
                LayoutNode::Leaf {
                    pane_id: *pane_id,
                    pid,
                    attachments,
                }
            }
            Self::Split {
                axis,
                share_milli,
                first,
                second,
            } => LayoutNode::Split {
                axis: *axis,
                share_milli: *share_milli,
                first: Box::new(first.to_protocol(meta)),
                second: Box::new(second.to_protocol(meta)),
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct ServerWindow {
    pub id: u32,
    pub title: String,
    pub active_pane: u32,
    pub root: PaneNode,
}

#[derive(Clone, Debug)]
pub struct ServerSession {
    pub windows: Vec<ServerWindow>,
    pub active_window: u32,
}

impl ServerSession {
    pub fn new(window_id: u32, pane_id: u32) -> Self {
        Self {
            windows: vec![ServerWindow {
                id: window_id,
                title: String::new(),
                active_pane: pane_id,
                root: PaneNode::Leaf(pane_id),
            }],
            active_window: window_id,
        }
    }

    pub fn active_pane_id(&self) -> Option<u32> {
        self.windows
            .iter()
            .find(|w| w.id == self.active_window)
            .or_else(|| self.windows.first())
            .map(|w| w.active_pane)
    }

    pub fn all_pane_ids(&self) -> Vec<u32> {
        let mut out = Vec::new();
        for window in &self.windows {
            window.root.collect(&mut out);
        }
        out
    }

    pub fn contains_pane(&self, pane_id: u32) -> bool {
        self.windows.iter().any(|w| w.root.contains(pane_id))
    }

    pub fn can_split(&self, target_pane_id: u32) -> Result<u32, Fault> {
        let window = self
            .windows
            .iter()
            .find(|w| w.root.contains(target_pane_id))
            .ok_or_else(|| Fault::new(ErrorCode::Missing, "pane does not exist in session"))?;
        if window.root.count() >= MAX_PANES_PER_WINDOW {
            return Err(Fault::new(ErrorCode::Capacity, "window pane limit reached"));
        }
        Ok(window.id)
    }

    pub fn apply_split(
        &mut self,
        target_pane_id: u32,
        new_pane_id: u32,
        axis: SplitAxis,
    ) -> Result<u32, Fault> {
        let window = self
            .windows
            .iter_mut()
            .find(|w| w.root.contains(target_pane_id))
            .ok_or_else(|| Fault::new(ErrorCode::Missing, "pane does not exist in session"))?;
        if window.root.count() >= MAX_PANES_PER_WINDOW {
            return Err(Fault::new(ErrorCode::Capacity, "window pane limit reached"));
        }
        if !window.root.split(target_pane_id, new_pane_id, axis) {
            return Err(Fault::new(
                ErrorCode::Missing,
                "pane does not exist in session",
            ));
        }
        window.active_pane = new_pane_id;
        let id = window.id;
        self.active_window = id;
        Ok(id)
    }

    pub fn can_add_window(&self) -> Result<(), Fault> {
        if self.windows.len() >= MAX_WINDOWS_PER_SESSION {
            return Err(Fault::new(
                ErrorCode::Capacity,
                "session window limit reached",
            ));
        }
        Ok(())
    }

    pub fn add_window(&mut self, window_id: u32, title: String, pane_id: u32) -> Result<(), Fault> {
        self.can_add_window()?;
        self.windows.push(ServerWindow {
            id: window_id,
            title,
            active_pane: pane_id,
            root: PaneNode::Leaf(pane_id),
        });
        self.active_window = window_id;
        Ok(())
    }

    /// Removes `pane_id` from whichever window owns it. Returns `true` when the
    /// session has no remaining windows and should be removed from the registry.
    pub fn remove_pane(&mut self, pane_id: u32) -> bool {
        let Some(win_idx) = self.windows.iter().position(|w| w.root.contains(pane_id)) else {
            return self.windows.is_empty();
        };
        let window = &mut self.windows[win_idx];
        if matches!(window.root, PaneNode::Leaf(id) if id == pane_id) {
            let removed_id = window.id;
            self.windows.remove(win_idx);
            if self.active_window == removed_id {
                self.active_window = self
                    .windows
                    .get(win_idx.min(self.windows.len().saturating_sub(1)))
                    .map_or(0, |w| w.id);
            }
        } else {
            window.root.remove(pane_id);
            if window.active_pane == pane_id {
                window.active_pane = window.root.first_pane();
            }
        }
        self.windows.is_empty()
    }

    pub fn select_pane(&mut self, window_id: u32, pane_id: u32) -> Result<(), Fault> {
        let window = self
            .windows
            .iter_mut()
            .find(|w| w.id == window_id)
            .ok_or_else(|| Fault::new(ErrorCode::Missing, "window does not exist in session"))?;
        if !window.root.contains(pane_id) {
            return Err(Fault::new(
                ErrorCode::Missing,
                "pane does not exist in window",
            ));
        }
        window.active_pane = pane_id;
        self.active_window = window_id;
        Ok(())
    }

    pub fn rename_window(&mut self, window_id: u32, title: String) -> Result<(), Fault> {
        let window = self
            .windows
            .iter_mut()
            .find(|w| w.id == window_id)
            .ok_or_else(|| Fault::new(ErrorCode::Missing, "window does not exist in session"))?;
        window.title = title;
        Ok(())
    }

    pub fn resize_split(&mut self, pane_id: u32, share_milli: u16) -> Result<(), Fault> {
        let window = self
            .windows
            .iter_mut()
            .find(|w| w.root.contains(pane_id))
            .ok_or_else(|| Fault::new(ErrorCode::Missing, "pane does not exist in session"))?;
        if !window.root.resize_split(pane_id, share_milli) {
            return Err(Fault::new(ErrorCode::Invalid, "pane is not inside a split"));
        }
        Ok(())
    }

    pub fn to_protocol(&self, session: Name, meta: &BTreeMap<u32, (u32, u16)>) -> SessionLayout {
        SessionLayout {
            session,
            active_window: self.active_window,
            windows: self
                .windows
                .iter()
                .map(|w| WindowLayout {
                    id: w.id,
                    title: w.title.clone(),
                    active_pane: w.active_pane,
                    root: w.root.to_protocol(meta),
                })
                .collect(),
        }
    }
}
