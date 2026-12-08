//! The command registry: every user-facing mutation is a named command, so menus, shortcuts,
//! bindings, scripts and the undo history all work at the same level.

use std::fmt;
use std::sync::Arc;

use mishmesh_document::{Node, Scene};
use mishmesh_store::{Handle, Transaction};
use serde_json::Value;

/// Reflection data for one command; frontends build menus and shortcuts from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandInfo {
    /// Stable id, e.g. `node.add`.
    pub id: &'static str,
    /// Menu text and undo label.
    pub label: &'static str,
    /// Menu to list it in, if any: a top-level menu, or a path to a submenu (`Mesh/Merge`).
    pub menu: Option<&'static str>,
    /// Portable shortcut texts, e.g. `Ctrl+D` (frontends map Ctrl to Cmd on macOS); the first is
    /// the one menus show. Each command lists its Blender key and the platform convention, so
    /// `X`, `Backspace` (the Mac's delete key) and `Ctrl+Backspace` all delete.
    pub shortcuts: &'static [&'static str],
}

/// A submenu with shortcuts of its own, which pop it up at the pointer (Blender's M for merge).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuInfo {
    /// Its path, as commands' `menu` names it.
    pub path: &'static str,
    /// Portable shortcut texts, as for commands.
    pub shortcuts: &'static [&'static str],
}

/// What a command sees besides the store: editor state it may depend on.
#[derive(Clone, Debug, Default)]
pub struct Context {
    /// Selected nodes, the active (most recently selected) one last.
    pub selection: Vec<Handle<Node>>,
    /// The scene the editor shows, where new nodes go.
    pub scene: Option<Handle<Scene>>,
    /// The mesh in edit mode, if any.
    pub edit: Option<crate::edit::EditState>,
    /// The active node's mesh, if it has one.
    pub active_mesh: Option<Handle<mishmesh_document::Mesh>>,
    /// The node whose light or camera is being edited in the viewport, if any.
    pub value_edit: Option<Handle<Node>>,
    /// Whether the active node has a light or a camera (whose values edit mode can change).
    pub active_has_values: bool,
    /// Whether the document has any animation.
    pub animations: bool,
    /// Where new objects go, in world space.
    pub placement: [f32; 3],
    /// The active view, as a camera would see it, if a frontend set it.
    pub view: Option<ViewPose>,
    /// The brush mode in edit mode (none outside it).
    pub brush: crate::brush::BrushMode,
}

/// A view as a glTF camera node would hold it (ADR-0046).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewPose {
    /// The eye, in world space.
    pub translation: [f32; 3],
    /// Turns -Z to where the view looks and +Y to its up, `(x, y, z, w)`.
    pub rotation: [f32; 4],
    pub projection: mishmesh_document::Projection,
}

impl Context {
    pub fn active(&self) -> Option<Handle<Node>> {
        self.selection.last().copied()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandError {
    UnknownCommand(String),
    /// The command's `poll` is false in the current context.
    Disabled(&'static str),
    InvalidArguments(String),
    /// A referenced row no longer exists.
    Stale(String),
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownCommand(id) => write!(f, "unknown command {id}"),
            Self::Disabled(id) => write!(f, "{id} isn't available right now"),
            Self::InvalidArguments(reason) => write!(f, "invalid arguments: {reason}"),
            Self::Stale(reason) => write!(f, "{reason}"),
        }
    }
}

impl std::error::Error for CommandError {}

impl From<mishmesh_store::StoreError> for CommandError {
    fn from(error: mishmesh_store::StoreError) -> Self {
        Self::Stale(error.to_string())
    }
}

/// A user-facing mutation. Runs inside a transaction labelled with its label; arguments are JSON
/// so every binding (cxx, Python, scripts) can pass them the same way.
pub trait Command: Send + Sync + 'static {
    fn info(&self) -> CommandInfo;

    /// Whether the command can run now (menu items are disabled otherwise).
    fn poll(&self, _context: &Context) -> bool {
        true
    }

    /// For a mode or toggle, whether it's on now; `None` for an ordinary command. Menus and
    /// toolbars show it as a check mark or a pressed button.
    fn checked(&self, _context: &Context) -> Option<bool> {
        None
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        args: &Value,
    ) -> Result<(), CommandError>;
}

/// Registered commands, in registration order, and submenus with shortcuts.
#[derive(Clone, Default)]
pub struct Registry {
    commands: Vec<Arc<dyn Command>>,
    menus: Vec<MenuInfo>,
    /// Ids of commands added at run time, which later additions may replace.
    added: Vec<&'static str>,
}

impl Registry {
    pub fn register(&mut self, command: impl Command) {
        let id = command.info().id;
        assert!(self.get(id).is_none(), "command {id} is registered twice");
        self.commands.push(Arc::new(command));
    }

    /// Adds a command at run time, replacing an earlier added one with the same id. Built-in ids
    /// are refused.
    pub fn add(&mut self, command: impl Command) -> Result<(), CommandError> {
        let id = command.info().id;
        match self.commands.iter().position(|c| c.info().id == id) {
            Some(index) if self.added.contains(&id) => {
                self.commands[index] = Arc::new(command);
            }
            Some(_) => {
                return Err(CommandError::InvalidArguments(format!(
                    "{id} is a built-in command"
                )));
            }
            None => {
                self.commands.push(Arc::new(command));
                self.added.push(id);
            }
        }
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Command>> {
        self.commands.iter().find(|c| c.info().id == id).cloned()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Arc<dyn Command>> {
        self.commands.iter()
    }

    pub fn register_menu(&mut self, menu: MenuInfo) {
        assert!(
            self.menus.iter().all(|m| m.path != menu.path),
            "menu {} is registered twice",
            menu.path
        );
        self.menus.push(menu);
    }

    pub fn menus(&self) -> impl Iterator<Item = MenuInfo> + '_ {
        self.menus.iter().copied()
    }
}

/// Packs a handle into a `u64` (index in the high half, generation in the low half), for JSON
/// arguments and bindings.
pub fn pack<T>(handle: Handle<T>) -> u64 {
    (u64::from(handle.index()) << 32) | u64::from(handle.generation())
}

pub fn unpack<T>(packed: u64) -> Handle<T> {
    Handle::from_row(mishmesh_store::RowRef {
        index: (packed >> 32) as u32,
        generation: packed as u32,
    })
}

/// Reads a packed handle argument: a JSON number, or a decimal string for JSON libraries that
/// only have doubles (Qt, JavaScript), which can't hold every `u64`.
pub fn handle_arg<T>(args: &Value, name: &str) -> Result<Handle<T>, CommandError> {
    let value = args.get(name);
    value
        .and_then(Value::as_u64)
        .or_else(|| value?.as_str()?.parse().ok())
        .map(unpack)
        .ok_or_else(|| CommandError::InvalidArguments(format!("`{name}` must be a node handle")))
}

/// Reads an optional `[x, y, z(, w)]` argument.
pub fn floats_arg<const N: usize>(
    args: &Value,
    name: &str,
) -> Result<Option<[f32; N]>, CommandError> {
    let Some(value) = args.get(name) else {
        return Ok(None);
    };
    let invalid = || CommandError::InvalidArguments(format!("`{name}` must be {N} numbers"));
    let array = value
        .as_array()
        .filter(|a| a.len() == N)
        .ok_or_else(invalid)?;
    let mut out = [0.0; N];
    for (slot, item) in out.iter_mut().zip(array) {
        *slot = item.as_f64().ok_or_else(invalid)? as f32;
    }
    Ok(Some(out))
}
