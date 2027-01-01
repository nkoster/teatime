use std::io;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use teatime_protocol::{Name, invalid};

use crate::config::valid_remote_endpoint;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitDirection {
    Right,
    Down,
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabMoveDirection {
    Left,
    Right,
}

/// Strongly typed, serializable action catalog shared across keybindings,
/// GUI controls, configuration inspection, and future CLI/IPC dispatchers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", content = "args")]
pub enum Action {
    #[serde(rename = "pane.focus")]
    PaneFocus { direction: Direction },
    #[serde(rename = "pane.balance")]
    PaneBalance,
    #[serde(rename = "pane.move")]
    PaneMove { direction: Direction },
    #[serde(rename = "pane.move_to_new_tab")]
    PaneMoveToNewTab,
    #[serde(rename = "pane.focus_next")]
    PaneFocusNext,
    #[serde(rename = "pane.focus_previous")]
    PaneFocusPrevious,
    #[serde(rename = "pane.resize")]
    PaneResize { direction: Direction },
    #[serde(rename = "pane.zoom")]
    PaneZoom,
    #[serde(rename = "pane.close")]
    PaneClose {
        #[serde(default)]
        kill: bool,
    },
    #[serde(rename = "pane.go_to")]
    PaneGoTo {
        #[serde(default)]
        index: Option<usize>,
    },
    #[serde(rename = "pane.split")]
    PaneSplit {
        direction: SplitDirection,
        #[serde(default)]
        host: Option<String>,
    },
    #[serde(rename = "pane.send_key")]
    PaneSendKey { key: String },
    #[serde(rename = "pane.reconnect")]
    PaneReconnect,
    #[serde(rename = "pane.history")]
    PaneHistory,
    #[serde(rename = "client.tab.goto")]
    TabGoto { index: usize },
    #[serde(rename = "client.tab.close")]
    TabClose,
    #[serde(rename = "client.tab.rename")]
    TabRename {
        #[serde(default)]
        title: Option<String>,
    },
    #[serde(rename = "client.tab.previous")]
    TabPrevious,
    #[serde(rename = "client.tab.next")]
    TabNext,
    #[serde(rename = "client.tab.last")]
    TabLast,
    #[serde(rename = "client.tab.move")]
    TabMove { direction: TabMoveDirection },
    #[serde(rename = "client.tab.new")]
    TabNew {
        #[serde(default)]
        host: Option<String>,
    },
    #[serde(rename = "client.find.open")]
    FindOpen,
    #[serde(rename = "client.config.reload")]
    ConfigReload,
    #[serde(rename = "client.sidebar.toggle")]
    SidebarToggle,
    #[serde(rename = "client.settings.open")]
    SettingsOpen,
    #[serde(rename = "client.window.new")]
    WindowNew,
    #[serde(rename = "client.window.close")]
    WindowClose,
    #[serde(rename = "client.window.fullscreen")]
    WindowFullscreen,
    #[serde(rename = "client.sessions.pick")]
    SessionsPick {
        #[serde(default)]
        host: Option<String>,
    },
    #[serde(rename = "session.rename")]
    SessionRename {
        #[serde(default)]
        name: Option<String>,
    },
    #[serde(rename = "clipboard.copy")]
    ClipboardCopy,
    #[serde(rename = "clipboard.paste")]
    ClipboardPaste,
}

impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Self::PaneFocus { .. } => "pane.focus",
            Self::PaneBalance => "pane.balance",
            Self::PaneMove { .. } => "pane.move",
            Self::PaneMoveToNewTab => "pane.move_to_new_tab",
            Self::PaneFocusNext => "pane.focus_next",
            Self::PaneFocusPrevious => "pane.focus_previous",
            Self::PaneResize { .. } => "pane.resize",
            Self::PaneZoom => "pane.zoom",
            Self::PaneClose { .. } => "pane.close",
            Self::PaneGoTo { .. } => "pane.go_to",
            Self::PaneSplit { .. } => "pane.split",
            Self::PaneSendKey { .. } => "pane.send_key",
            Self::PaneReconnect => "pane.reconnect",
            Self::PaneHistory => "pane.history",
            Self::TabGoto { .. } => "client.tab.goto",
            Self::TabClose => "client.tab.close",
            Self::TabRename { .. } => "client.tab.rename",
            Self::TabPrevious => "client.tab.previous",
            Self::TabNext => "client.tab.next",
            Self::TabLast => "client.tab.last",
            Self::TabMove { .. } => "client.tab.move",
            Self::TabNew { .. } => "client.tab.new",
            Self::FindOpen => "client.find.open",
            Self::ConfigReload => "client.config.reload",
            Self::SidebarToggle => "client.sidebar.toggle",
            Self::SettingsOpen => "client.settings.open",
            Self::WindowNew => "client.window.new",
            Self::WindowClose => "client.window.close",
            Self::WindowFullscreen => "client.window.fullscreen",
            Self::SessionsPick { .. } => "client.sessions.pick",
            Self::SessionRename { .. } => "session.rename",
            Self::ClipboardCopy => "clipboard.copy",
            Self::ClipboardPaste => "clipboard.paste",
        }
    }

    pub fn args_value(&self) -> Value {
        serde_json::to_value(self)
            .ok()
            .and_then(|mut v| v.as_object_mut().and_then(|o| o.remove("args")))
            .unwrap_or(Value::Null)
    }

    pub fn args_display(&self) -> String {
        match self.args_value() {
            Value::Null => "-".to_owned(),
            other => other.to_string(),
        }
    }

    pub fn validate(&self) -> io::Result<()> {
        match self {
            Self::PaneGoTo { index: Some(0) } => {
                Err(invalid("pane.go_to index must be 1 or greater"))
            }
            Self::TabGoto { index: 0 } => {
                Err(invalid("client.tab.goto index must be 1 or greater"))
            }
            Self::PaneSplit {
                host: Some(host), ..
            }
            | Self::TabNew { host: Some(host) }
            | Self::SessionsPick { host: Some(host) }
                if !valid_remote_endpoint(host) =>
            {
                Err(invalid("action host destination is invalid"))
            }
            Self::TabRename { title: Some(title) }
                if title.len() > 64 || title.chars().any(char::is_control) =>
            {
                Err(invalid("tab title must be <= 64 non-control characters"))
            }
            Self::SessionRename { name: Some(name) } => {
                let _: Name = name.parse()?;
                Ok(())
            }
            Self::PaneSendKey { key } => {
                crate::keybind::encode_key_spec(key)?;
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_serializes_with_canonical_dotted_names_and_validates() {
        let action = Action::PaneSplit {
            direction: SplitDirection::Right,
            host: None,
        };
        let json = serde_json::to_string(&action).unwrap();
        assert!(json.contains("\"action\":\"pane.split\""));
        assert_eq!(serde_json::from_str::<Action>(&json).unwrap(), action);
        assert_eq!(action.name(), "pane.split");
        action.validate().unwrap();

        assert!(Action::TabGoto { index: 0 }.validate().is_err());
        assert!(Action::PaneGoTo { index: Some(0) }.validate().is_err());
        assert!(
            Action::PaneSendKey {
                key: "Ctrl+B".into()
            }
            .validate()
            .is_ok()
        );
        assert!(
            Action::PaneSendKey {
                key: "Invalid+Key+Combo".into()
            }
            .validate()
            .is_err()
        );

        let resize = Action::PaneResize {
            direction: Direction::Right,
        };
        let resize_json = serde_json::to_string(&resize).unwrap();
        assert!(resize_json.contains("\"action\":\"pane.resize\""));
        assert_eq!(
            serde_json::from_str::<Action>(&resize_json).unwrap(),
            resize
        );
        assert_eq!(resize.name(), "pane.resize");

        let auto_split = Action::PaneSplit {
            direction: SplitDirection::Auto,
            host: None,
        };
        let auto_json = serde_json::to_string(&auto_split).unwrap();
        assert!(auto_json.contains("\"direction\":\"auto\""));
        assert_eq!(
            serde_json::from_str::<Action>(&auto_json).unwrap(),
            auto_split
        );

        let tab_move = Action::TabMove {
            direction: TabMoveDirection::Left,
        };
        let tab_move_json = serde_json::to_string(&tab_move).unwrap();
        assert!(tab_move_json.contains("\"action\":\"client.tab.move\""));
        assert_eq!(
            serde_json::from_str::<Action>(&tab_move_json).unwrap(),
            tab_move
        );
        assert_eq!(tab_move.name(), "client.tab.move");
        assert_eq!(Action::PaneFocusPrevious.name(), "pane.focus_previous");
    }
}
