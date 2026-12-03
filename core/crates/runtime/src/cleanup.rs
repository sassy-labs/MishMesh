//! File → Clean Up: removing objects nothing uses (ADR-0037).

use mishmesh_store::Transaction;
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Registry};

struct RemoveUnused;

impl Command for RemoveUnused {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "document.remove_unused",
            label: "Remove Unused Objects",
            // Blender's File → Clean Up → Purge Unused Data, which has no default key either.
            menu: Some("File/Clean Up"),
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, _: &Value) -> Result<(), CommandError> {
        let removed = mishmesh_gltf::remove_unused(tx)?;
        if removed.is_empty() {
            Err(CommandError::InvalidArguments(
                "nothing in the document is unused".into(),
            ))
        } else {
            Ok(())
        }
    }
}

pub(crate) fn register(registry: &mut Registry) {
    registry.register(RemoveUnused);
}
