//! Which scene the editor shows (ADR-0020). Viewing state, like the shown material variant:
//! looking at another scene isn't undoable, doesn't modify the file and isn't saved. Files open
//! showing their default scene, the one viewers show; making another scene the default is a
//! separate edit (`scene.set_default`).

use mishmesh_document::{Asset, Scene};
use mishmesh_store::{Handle, Read, Table, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Registry, handle_arg};

/// The viewed scene. At most one row; none (or a deleted scene) shows the default scene.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Session)]
pub struct ViewedScene {
    #[index]
    pub scene: Option<Handle<Scene>>,
}

/// The scene the editor shows: the viewed one, else the default one, else the first.
pub fn shown_scene(read: &impl Read) -> Option<Handle<Scene>> {
    let viewed = read
        .has_table::<ViewedScene>()
        .then(|| read.rows::<ViewedScene>().next())
        .flatten()
        .and_then(|row| *read.get(ViewedScene::SCENE, row).ok()?);
    let default = || {
        read.rows::<Asset>()
            .next()
            .and_then(|asset| *read.get(Asset::DEFAULT_SCENE, asset).ok()?)
    };
    viewed
        .filter(|&scene| read.contains(scene))
        .or_else(|| default().filter(|&scene| read.contains(scene)))
        .or_else(|| read.rows::<Scene>().next())
}

pub(crate) fn register(registry: &mut Registry) {
    registry.register(ViewScene);
}

/// Shows a scene: `{"scene": <packed id>}`, or `null` for the default scene.
struct ViewScene;

impl Command for ViewScene {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "scene.view",
            label: "View Scene",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        _context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let scene = match args.get("scene") {
            None | Some(Value::Null) => None,
            Some(_) => {
                let scene: Handle<Scene> = handle_arg(args, "scene")?;
                if !tx.contains(scene) {
                    return Err(CommandError::Stale("that scene no longer exists".into()));
                }
                Some(scene)
            }
        };
        let existing = tx.rows::<ViewedScene>().next();
        let row = existing.unwrap_or_else(|| tx.insert_row(ViewedScene::default()));
        tx.set(ViewedScene::SCENE, row, scene)?;
        Ok(())
    }
}
