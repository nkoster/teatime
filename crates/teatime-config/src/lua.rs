use std::{cell::RefCell, io, path::PathBuf, rc::Rc};

use mlua::{HookTriggers, Lua, StdLib, Table, Value, VmState};
use serde::Deserialize;
use serde_json::{Map, Value as Json};
use teatime_protocol::invalid;

use crate::{
    config::{Config, Remote, Theme},
    keybind::{BindingEntry, BindingSource, parse_sequence},
    storage::{Paths, read_bytes},
};

const MEMORY_LIMIT: usize = 8 * 1024 * 1024;
const HOOK_INTERVAL: u32 = 1000;
const INSTRUCTION_LIMIT: u32 = 200_000;
const MAX_DECLARATIONS: usize = 256;
const MAX_VALUE_BYTES: usize = 512 * 1024;
const MAX_VALUE_DEPTH: usize = 12;

enum Declaration {
    Config(Map<String, Json>),
    Bind(BindingEntry),
    Theme(Theme),
    Remote(Remote),
}

#[derive(Default)]
pub struct Layer {
    path: PathBuf,
    declarations: Vec<(usize, Declaration)>,
}

impl Layer {
    pub fn load(paths: &Paths) -> io::Result<Self> {
        let path = paths.lua_file();
        let decorate = |error: mlua::Error| invalid(format!("{}: {error}", path.display()));
        let Some(source) =
            read_bytes(&path).map_err(|error| invalid(format!("{}: {error}", path.display())))?
        else {
            return Ok(Self::default());
        };
        let lua = Lua::new_with(StdLib::NONE, mlua::LuaOptions::default()).map_err(decorate)?;
        lua.set_memory_limit(MEMORY_LIMIT).map_err(decorate)?;
        let ticks = std::cell::Cell::new(0);
        lua.set_hook(
            HookTriggers::new().every_nth_instruction(HOOK_INTERVAL),
            move |_, _| {
                ticks.set(ticks.get() + HOOK_INTERVAL);
                if ticks.get() >= INSTRUCTION_LIMIT {
                    return Err(mlua::Error::runtime("Lua instruction limit exceeded"));
                }
                Ok(VmState::Continue)
            },
        )
        .map_err(decorate)?;
        let declarations = Rc::new(RefCell::new(Vec::new()));
        let remaining = Rc::new(RefCell::new(MAX_VALUE_BYTES));
        let api = lua.create_table().map_err(decorate)?;
        for name in ["config", "bind", "theme", "remote"] {
            let declarations = declarations.clone();
            let remaining = remaining.clone();
            let function = lua
                .create_function(move |lua, table: Table| {
                    let mut declarations = declarations.borrow_mut();
                    if declarations.len() >= MAX_DECLARATIONS {
                        return Err(mlua::Error::runtime("too many Lua declarations"));
                    }
                    let line = lua
                        .inspect_stack(1, |debug| debug.current_line())
                        .flatten()
                        .unwrap_or(1);
                    let value = to_json(Value::Table(table), &mut remaining.borrow_mut(), 0)?;
                    let declaration = match name {
                        "config" => {
                            let mut patch =
                                serde_json::from_value(value).map_err(mlua::Error::external)?;
                            crate::config::remove_legacy_icon(&mut patch);
                            Declaration::Config(patch)
                        }
                        "bind" => Declaration::Bind(decode_binding(value)?),
                        "theme" => Declaration::Theme(
                            serde_json::from_value(value).map_err(mlua::Error::external)?,
                        ),
                        _ => Declaration::Remote(
                            serde_json::from_value(value).map_err(mlua::Error::external)?,
                        ),
                    };
                    declarations.push((line, declaration));
                    Ok(())
                })
                .map_err(decorate)?;
            api.set(name, function).map_err(decorate)?;
        }
        let globals = lua.create_table().map_err(decorate)?;
        globals
            .set("teatime", readonly(&lua, api).map_err(decorate)?)
            .map_err(decorate)?;
        lua.load(source)
            .set_name(format!("@{}", path.display()))
            .set_mode(mlua::ChunkMode::Text)
            .set_environment(readonly(&lua, globals).map_err(decorate)?)
            .exec()
            .map_err(decorate)?;
        drop(lua);
        Ok(Self {
            path,
            declarations: std::mem::take(&mut *declarations.borrow_mut()),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.declarations.is_empty()
    }

    pub fn apply(&self, base: &Config) -> io::Result<Config> {
        let mut config = base.clone();
        for (line, declaration) in &self.declarations {
            self.apply_one(&mut config, *line, declaration)
                .map_err(|error| invalid(format!("{}:{line}: {error}", self.path.display())))?;
        }
        Ok(config)
    }

    fn apply_one(
        &self,
        config: &mut Config,
        line: usize,
        declaration: &Declaration,
    ) -> io::Result<()> {
        match declaration {
            Declaration::Config(patch) => {
                let mut value = serde_json::to_value(&*config)?;
                for (key, replacement) in patch {
                    if !matches!(
                        key.as_str(),
                        "appearance" | "window" | "terminal" | "server" | "keybindings"
                    ) {
                        return Err(invalid(format!("unknown or reserved setting '{key}'")));
                    }
                    let patch = replacement
                        .as_object()
                        .ok_or_else(|| invalid(format!("'{key}' requires a table")))?;
                    if key == "keybindings" && patch.contains_key("bindings") {
                        return Err(invalid("use teatime.bind to declare bindings"));
                    }
                    merge(&mut value[key], patch)?;
                }
                let mut next: Config = serde_json::from_value(value)?;
                crate::config::migrate_legacy_theme_names(&mut next);
                next.binding_sources = std::mem::take(&mut config.binding_sources);
                *config = next;
            }
            Declaration::Bind(entry) => {
                let prefix = config.keybindings.prefix_stroke()?;
                let sequence = parse_sequence(&entry.keys, prefix)?;
                config.keybindings.bindings.retain(|old| {
                    parse_sequence(&old.keys, prefix).is_ok_and(|seq| seq != sequence)
                });
                config.keybindings.bindings.push(entry.clone());
                config.binding_sources.insert(
                    entry.keys.clone(),
                    BindingSource::File {
                        path: self.path.clone(),
                        line: Some(line),
                    },
                );
            }
            Declaration::Theme(theme) => {
                config.custom_themes.retain(|old| old.name != theme.name);
                config.custom_themes.push(theme.clone());
            }
            Declaration::Remote(remote) => {
                config.remote_hosts.retain(|old| old.host != remote.host);
                config.remote_hosts.push(remote.clone());
            }
        }
        config.validate()
    }
}

fn decode_binding(mut value: Json) -> mlua::Result<BindingEntry> {
    match BindingEntry::deserialize(&value) {
        Ok(entry) => Ok(entry),
        Err(error) => {
            if let Some(fields) = value.as_object_mut()
                && !fields.contains_key("args")
            {
                // Some actions have an argument table with only optional fields.
                fields.insert("args".into(), Json::Object(Map::new()));
                if let Ok(entry) = serde_json::from_value(value) {
                    return Ok(entry);
                }
            }
            Err(mlua::Error::external(error))
        }
    }
}

fn merge(target: &mut Json, patch: &Map<String, Json>) -> io::Result<()> {
    for (key, value) in patch {
        let field = target
            .get_mut(key)
            .ok_or_else(|| invalid(format!("unknown setting '{key}'")))?;
        if let Some(patch) = value.as_object() {
            merge(field, patch)?;
        } else {
            *field = value.clone();
        }
    }
    Ok(())
}

fn readonly(lua: &Lua, entries: Table) -> mlua::Result<Table> {
    let proxy = lua.create_table()?;
    let metatable = lua.create_table()?;
    metatable.set("__index", entries)?;
    metatable.set(
        "__newindex",
        lua.create_function(|_, _: mlua::MultiValue| {
            Err::<(), _>(mlua::Error::runtime(
                "configuration globals are read-only; use local variables",
            ))
        })?,
    )?;
    proxy.set_metatable(Some(metatable))?;
    Ok(proxy)
}

// Budget copied data as well as VM allocations. Repeated references to the same table
// consume the budget on each visit, and cycles hit the depth bound before recursion grows.
fn to_json(value: Value, remaining: &mut usize, depth: usize) -> mlua::Result<Json> {
    fn charge(remaining: &mut usize, bytes: usize) -> mlua::Result<()> {
        *remaining = remaining
            .checked_sub(bytes)
            .ok_or_else(|| mlua::Error::runtime("Lua declarations exceed the data limit"))?;
        Ok(())
    }
    charge(remaining, 32)?;
    if depth > MAX_VALUE_DEPTH {
        return Err(mlua::Error::runtime(
            "Lua declaration is too deeply nested or cyclic",
        ));
    }
    Ok(match value {
        Value::Boolean(value) => Json::Bool(value),
        Value::Integer(value) => Json::from(value),
        Value::Number(value) if value.is_finite() => Json::from(value),
        Value::String(value) => {
            charge(remaining, value.as_bytes().len())?;
            Json::String(value.to_str()?.to_owned())
        }
        Value::Table(table) => {
            let mut fields = Map::new();
            let mut indices = std::collections::BTreeMap::new();
            for pair in table.pairs::<Value, Value>() {
                let (key, value) = pair?;
                let value = to_json(value, remaining, depth + 1)?;
                match key {
                    Value::String(key) => {
                        charge(remaining, key.as_bytes().len())?;
                        fields.insert(key.to_str()?.to_owned(), value);
                    }
                    Value::Integer(index) if index > 0 => {
                        indices.insert(index, value);
                    }
                    _ => return Err(mlua::Error::runtime("invalid Lua table key")),
                }
            }
            if indices.is_empty() {
                Json::Object(fields)
            } else if fields.is_empty() && indices.keys().copied().eq(1..=indices.len() as i64) {
                Json::Array(indices.into_values().collect())
            } else {
                return Err(mlua::Error::runtime(
                    "Lua arrays must have consecutive integer keys",
                ));
            }
        }
        _ => return Err(mlua::Error::runtime("unsupported Lua declaration value")),
    })
}
