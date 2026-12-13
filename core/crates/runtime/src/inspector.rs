//! The inspector's view model (ADR-0020): what to show for one object of the document (a node, a
//! material, any row), as sections of fields read by reflection, for frontends to draw
//! generically; and the commands that change what an object is made of.
//!
//! An object's sections are:
//! - the object itself;
//! - the *components* it references (a node's mesh, camera and skin), each with how many objects
//!   use it, since glTF lets objects share them;
//! - its *attached* rows: rows of tables whose first column is an indexed reference to it (a
//!   node's visibility, a material's extensions, a mesh's primitives). A table of nothing but
//!   references (a link, such as a node's light) shows what it links to instead.
//!
//! Commands: `object.add_component` (`{"table": "MaterialClearcoat", "owner": handle}`),
//! `object.remove_component` (`{"table", "row"}`), `object.make_single_user`
//! (`{"table", "row", "user": {"table", "row", "column"}}`: copies a shared component, with what's
//! attached to it, for one of its users) and `object.new` (see [`NewObject`]).

use mishmesh_store::{
    Dynamic, Handle, Hint, Read, RowRef, TableClass, TableId, TableInfo, Transaction,
};
use serde_json::{Value, json};

use crate::command::{Command, CommandError, CommandInfo, Context, Registry};
use crate::posed::Posed;
use crate::reflect::to_json;

/// Packs a row reference the way handles are written in JSON.
pub(crate) fn packed(row: RowRef) -> u64 {
    u64::from(row.index) << 32 | u64::from(row.generation)
}

fn unpacked(id: u64) -> RowRef {
    RowRef {
        index: (id >> 32) as u32,
        generation: id as u32,
    }
}

/// The table a column's handles point into, if it holds handles.
fn reference_target(read: &impl Read, column: &mishmesh_store::ColumnDef) -> Option<&'static str> {
    if let Some(mishmesh_store::ColumnKind::Ref { table, .. }) = column.kind() {
        return read
            .schema()
            .find(|t| t.name == table.as_str())
            .map(|t| t.name);
    }
    let type_name = column.type_name();
    let inner = type_name.split("Handle<").nth(1)?;
    let name = inner.split(['>', ',']).next()?.rsplit("::").next()?;
    read.schema().find(|t| t.name == name).map(|t| t.name)
}

/// Words of a column or table name for people: `base_color_factor` → `Base color factor`,
/// `MaterialClearcoat` → `Material clearcoat`, `buffer_uri` → `Buffer URI`.
pub(crate) fn label(name: &str) -> String {
    sentence(name)
        .split(' ')
        .map(|word| match word {
            "uri" | "Uri" => "URI",
            word => word,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn sentence(name: &str) -> String {
    let mut words = String::new();
    for (i, c) in name.chars().enumerate() {
        if c == '_' {
            words.push(' ');
        } else if c.is_uppercase() && i > 0 {
            words.push(' ');
            words.extend(c.to_lowercase());
        } else {
            words.push(c);
        }
    }
    let mut chars = words.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A hint's name in the view model.
fn hint_name(hint: &Hint) -> Option<&'static str> {
    match hint {
        Hint::Color => Some("color"),
        Hint::Angle => Some("angle"),
        Hint::Index => Some("index"),
        Hint::Optional => Some("optional"),
        Hint::Choices(_) => None,
    }
}

/// Columns that structure the document (owners, order, links) or carry raw JSON: not fields.
fn hidden(info: &TableInfo<'_>, column: u16) -> bool {
    let name = info.columns[usize::from(column)].name();
    name == "order"
        || name.ends_with("extras")
        || name.ends_with("extensions")
        // The asset's extension lists: its extensions section lists every extension in use.
        || name.starts_with("extensions_")
        || info.indexes.iter().any(|index| index.column() == column)
}

/// A row's name, if its table has one.
fn name_of(read: &impl Read, info: &TableInfo<'_>, row: RowRef) -> Option<String> {
    let column = info.columns.iter().position(|c| c.name() == "name")?;
    match read.reflect(info.id, row, column as u16).ok()? {
        Dynamic::String(name) if !name.is_empty() => Some(name),
        _ => None,
    }
}

/// The name of `row` of `table`, if it has one.
pub(crate) fn name(read: &impl Read, table: &str, row: RowRef) -> Option<String> {
    let info = read.schema().find(|t| t.name == table)?;
    name_of(read, &info, row)
}

fn title(read: &impl Read, info: &TableInfo<'_>, row: RowRef) -> String {
    match name_of(read, info, row) {
        Some(name) => format!("{} “{name}”", label(info.name)),
        None => label(info.name),
    }
}

/// How many of the document's other rows use `row` of `table` (rows attached to it aside).
pub(crate) fn users(read: &impl Read, table: &str, row: RowRef) -> usize {
    let target = Dynamic::Handle {
        table: read
            .schema()
            .find(|t| t.name == table)
            .map_or("", |t| t.name),
        id: packed(row),
    };
    let mut count = 0;
    for info in read.schema().filter(|t| t.class == TableClass::Authored) {
        for (column, def) in info.columns.iter().enumerate() {
            // Rows attached to it (its primitives, its extensions) are part of it, not users.
            if reference_target(read, def) != Some(table)
                || (column == 0 && owner_column(read, &info, table))
            {
                continue;
            }
            count += read
                .rows_of(info.id)
                .filter(|&r| read.reflect(info.id, r, column as u16).ok().as_ref() == Some(&target))
                .count();
        }
    }
    count
}

/// The first column of `info`, if it's an indexed reference into `owner`.
pub(crate) fn owner_column(read: &impl Read, info: &TableInfo<'_>, owner: &str) -> bool {
    let Some(first) = info.columns.first() else {
        return false;
    };
    info.indexes.iter().any(|index| index.column() == 0)
        && reference_target(read, first) == Some(owner)
}

/// The rows of `info` attached to `row` of `owner`.
pub(crate) fn attached_rows(
    read: &impl Read,
    info: &TableInfo<'_>,
    owner: &str,
    row: RowRef,
) -> Vec<RowRef> {
    if !owner_column(read, info, owner) {
        return Vec::new();
    }
    let target = Dynamic::Handle {
        table: info_name(read, owner),
        id: packed(row),
    };
    read.rows_of(info.id)
        .filter(|&r| read.reflect(info.id, r, 0).ok().as_ref() == Some(&target))
        .collect()
}

fn info_name(read: &impl Read, table: &str) -> &'static str {
    read.schema()
        .find(|t| t.name == table)
        .map_or("", |t| t.name)
}

/// Inserts a default row of a document table that can be added to an object, owned by `owner`:
/// `None` if the table isn't one (an empty primitive or instancing would mean nothing).
// Some of the tables have no column but their owner, so the update is sometimes needless.
#[allow(clippy::needless_update)]
pub(crate) fn insert_component(
    tx: &mut Transaction<'_>,
    table: &str,
    owner: RowRef,
) -> Option<RowRef> {
    use mishmesh_document as doc;
    macro_rules! component {
        ($($table:ident . $owner:ident),*) => {
            match table {
                $(stringify!($table) => Some(
                    tx.insert_row(doc::$table {
                        $owner: Some(Handle::from_row(owner)),
                        ..Default::default()
                    })
                    .row(),
                ),)*
                _ => None,
            }
        };
    }
    component!(
        MaterialIor.material,
        MaterialSpecular.material,
        MaterialClearcoat.material,
        MaterialSheen.material,
        MaterialTransmission.material,
        MaterialVolume.material,
        MaterialIridescence.material,
        MaterialAnisotropy.material,
        MaterialDispersion.material,
        MaterialDiffuseTransmission.material,
        MaterialEmissiveStrength.material,
        MaterialUnlit.material,
        NodeVisibility.node,
        NodeSelectability.node,
        NodeHoverability.node,
        RigidBody.node,
        Collider.node,
        Trigger.node,
        NodeJoint.node
    )
}

/// Whether rows of `info` can be added to an object: run-time tables (Python's), and the
/// document's own components with meaningful defaults.
fn addable(info: &TableInfo<'_>) -> bool {
    const DOCUMENT: &[&str] = &[
        "MaterialIor",
        "MaterialSpecular",
        "MaterialClearcoat",
        "MaterialSheen",
        "MaterialTransmission",
        "MaterialVolume",
        "MaterialIridescence",
        "MaterialAnisotropy",
        "MaterialDispersion",
        "MaterialDiffuseTransmission",
        "MaterialEmissiveStrength",
        "MaterialUnlit",
        "NodeVisibility",
        "NodeSelectability",
        "NodeHoverability",
        "RigidBody",
        "Collider",
        "Trigger",
        "NodeJoint",
    ];
    info.dynamic || DOCUMENT.contains(&info.name)
}

/// Whether every column after the first holds references: a link table.
fn is_link(read: &impl Read, info: &TableInfo<'_>) -> bool {
    info.columns.len() > 1
        && info.columns[1..]
            .iter()
            .all(|c| reference_target(read, c).is_some())
}

/// The fields of one row: each shown column's value, whether it can be set, and its choices.
fn fields(read: &impl Read, info: &TableInfo<'_>, row: RowRef) -> Vec<Value> {
    let mut fields = Vec::new();
    for (index, def) in info.columns.iter().enumerate() {
        let column = index as u16;
        if hidden(info, column) {
            continue;
        }
        let Ok(mut value) = read.reflect(info.id, row, column) else {
            continue;
        };
        // A choice carrying data (a node's kept matrix, ADR-0064) shows as the choice it is.
        if matches!(def.hint(), Some(Hint::Choices(_)))
            && let Some(Dynamic::String(choice)) = value.get("type")
        {
            value = Dynamic::String(choice.clone());
        }
        // References are chosen from their table's rows; bulk data isn't edited here.
        let editable = info.class == TableClass::Authored && !matches!(value, Dynamic::Data { .. });
        let mut field = json!({
            "column": def.name(),
            "label": label(def.name()),
            "value": to_json(&value),
            "editable": editable,
        });
        // Animated by the active animation (an animation pointer): "animated", or "keyed" with a
        // key at the current frame. Editing it keys it there.
        if let Some(state) = crate::sheet::column_animation(read, info.id, row, def.name()) {
            field["animation"] = json!(state);
        }
        // What an animation can key of it (Insert Keyframe in its context menu).
        let pointers = crate::sheet::column_pointers(read, info.id, row, def.name());
        if !pointers.is_empty() {
            field["pointers"] = Value::Array(pointers);
        }
        // How the value is shown: the column's hint (or its choices), and hints for fields
        // within it, by path ("" for the value itself).
        let mut hints = serde_json::Map::new();
        match def.hint() {
            Some(Hint::Choices(choices)) => field["options"] = json!(choices.as_ref()),
            Some(hint) => {
                hints.insert(String::new(), json!(hint_name(hint)));
            }
            None => {}
        }
        // And the values fields within it can take (a projection's type), by path.
        let mut choices = serde_json::Map::new();
        for (path, hint) in def.nested_hints() {
            if let Hint::Choices(names) = &hint {
                choices.insert(path.to_owned(), json!(names.as_ref()));
            } else if let Some(name) = hint_name(&hint) {
                hints.insert(path.to_owned(), json!(name));
            }
        }
        if !choices.is_empty() {
            field["choices"] = Value::Object(choices);
        }
        if !hints.is_empty() {
            field["hints"] = Value::Object(hints);
        }
        if let Some(target) = reference_target(read, def) {
            field["references"] = json!(target);
            // A new object can be made for it (`object.new`).
            if creatable(target) {
                field["creatable"] = json!(true);
            }
        }
        // An optional number (a light's range, a volume's attenuation distance): unset means
        // something, so it can be set and cleared.
        if def.type_name().ends_with("Option<f32>") {
            field["optional"] = json!(true);
        }
        // Optional references (a primitive's material) can be cleared.
        // Optional text (an image's URI, the buffer's file name): typed in even when unset.
        if def.type_name() == std::any::type_name::<Option<String>>() {
            field["text"] = json!(true);
        }
        if def.type_name().starts_with("core::option::Option<") {
            field["nullable"] = json!(true);
        }
        // A material's texture slot: a texture can be chosen for it, with its UV set and
        // transform.
        if def.type_name() == std::any::type_name::<Option<mishmesh_document::TextureRef>>() {
            field["texture_slot"] = json!(true);
            field["creatable"] = json!(true);
        }
        fields.push(field);
    }
    fields
}

fn section(
    read: &impl Read,
    info: &TableInfo<'_>,
    row: RowRef,
    kind: &str,
    user: Option<Value>,
) -> Value {
    let mut section = json!({
        "table": info.name,
        "row": packed(row),
        "title": title(read, info, row),
        "kind": kind,
        "users": users(read, info.name, row),
        "fields": fields(read, info, row),
    });
    if let Some(user) = user {
        section["user"] = user;
    }
    section
}

/// The rows of `table` a reference can point at, for choosing one: `[{"row", "title"}]`, titled
/// by name or by their position (`Material 2`).
pub fn rows(read: &impl Read, table: &str) -> Value {
    let Some(info) = read.schema().find(|t| t.name == table) else {
        return json!([]);
    };
    read.rows_of(info.id)
        .enumerate()
        .map(|(index, row)| {
            json!({
                "row": packed(row),
                "title": name_of(read, &info, row)
                    .unwrap_or_else(|| format!("{} {index}", label(info.name))),
            })
        })
        .collect()
}

/// The inspector's sections for `row` of `table`, as JSON (see the module documentation), with
/// animated values at their pose. Empty if the row doesn't exist.
pub fn inspect(read: &impl Read, table: &str, row: u64) -> Value {
    let read = &Posed::new(read);
    let row = unpacked(row);
    let Some(info) = read.schema().find(|t| t.name == table) else {
        return json!([]);
    };
    if read.reflect(info.id, row, 0).is_err() {
        return json!([]);
    }
    let mut sections = vec![section(read, &info, row, "self", None)];
    // What can be added: attachable tables without a row for this object yet.
    let mut can_add = Vec::new();

    // Components it references.
    for (index, def) in info.columns.iter().enumerate() {
        let column = index as u16;
        if info.indexes.iter().any(|i| i.column() == column) {
            continue;
        }
        let Some(target) = reference_target(read, def) else {
            continue;
        };
        // An unset one that can be made new (a node's camera): offered with the components.
        if matches!(read.reflect(info.id, row, column), Ok(Dynamic::None))
            && creatable(target)
            && info.class == TableClass::Authored
        {
            can_add.push(json!({
                "table": target,
                "label": label(target),
                "new": { "assign": { "table": info.name, "row": packed(row), "column": def.name() } },
            }));
        }
        if let Ok(Dynamic::Handle { id, .. }) = read.reflect(info.id, row, column)
            && let Some(target_info) = read.schema().find(|t| t.name == target)
        {
            let user = json!({ "table": info.name, "row": packed(row), "column": def.name() });
            sections.push(section(
                read,
                &target_info,
                unpacked(id),
                "component",
                Some(user),
            ));
            // What's attached to the component (a mesh's primitives, with their materials), under
            // it.
            let parent = json!({ "table": target_info.name, "row": id });
            for other in read.schema().filter(|t| t.class == TableClass::Authored) {
                if is_link(read, &other) {
                    continue;
                }
                // A mesh's variant mappings are its Material Variants section.
                if other.name == "VariantMapping" {
                    continue;
                }
                let rows = attached_rows(read, &other, target_info.name, unpacked(id));
                let numbered = rows.len() > 1 || other.name == "Primitive";
                for (index, attached) in rows.into_iter().enumerate() {
                    let mut nested = section(read, &other, attached, "attached", None);
                    nested["parent"] = parent.clone();
                    if numbered && name_of(read, &other, attached).is_none() {
                        nested["title"] = json!(format!("{} {index}", label(other.name)));
                    }
                    sections.push(nested);
                }
            }
            if target_info.name == "Mesh" {
                let mesh = Handle::from_row(unpacked(id));
                let mut morphs = crate::morph::section(read, mesh);
                morphs["parent"] = parent.clone();
                sections.push(morphs);
                let mut variants = crate::variants::section(read, mesh);
                variants["parent"] = parent;
                sections.push(variants);
            }
        }
    }

    // Rows attached to it.
    for other in read.schema().filter(|t| t.class == TableClass::Authored) {
        if !owner_column(read, &other, info.name) {
            continue;
        }
        // A mesh's variant mappings are its Material Variants section.
        if other.name == "VariantMapping" {
            continue;
        }
        let rows = attached_rows(read, &other, info.name, row);
        if rows.is_empty() && !is_link(read, &other) && addable(&other) {
            can_add.push(json!({ "table": other.name, "label": label(other.name) }));
        }
        // A node without a light can be given a new one.
        if rows.is_empty() && other.name == "NodeLight" {
            can_add.push(json!({
                "table": "Light",
                "label": "Light",
                "new": { "link": { "table": "NodeLight", "owner": packed(row) } },
            }));
        }
        for (index, attached) in rows.into_iter().enumerate() {
            if is_link(read, &other) {
                for (index, def) in other.columns.iter().enumerate().skip(1) {
                    let Some(target) = reference_target(read, def) else {
                        continue;
                    };
                    if let Ok(Dynamic::Handle { id, .. }) =
                        read.reflect(other.id, attached, index as u16)
                        && let Some(target_info) = read.schema().find(|t| t.name == target)
                    {
                        let user = json!({
                            "table": other.name, "row": packed(attached), "column": def.name()
                        });
                        let mut linked =
                            section(read, &target_info, unpacked(id), "component", Some(user));
                        linked["link"] = json!({ "table": other.name, "row": packed(attached) });
                        sections.push(linked);
                    }
                }
            } else {
                let mut attached_section = section(read, &other, attached, "attached", None);
                if other.name == "Primitive" && name_of(read, &other, attached).is_none() {
                    attached_section["title"] = json!(format!("Primitive {index}"));
                }
                sections.push(attached_section);
            }
        }
    }
    // A node without a camera can be given a new one; the document can get new material variants.
    if info.name == "Node"
        && read
            .reflect(info.id, row, column_index(&info, "camera"))
            .ok()
            == Some(Dynamic::None)
    {
        can_add.push(json!({
            "table": "Camera",
            "label": "Camera",
            "new": { "assign": { "table": "Node", "row": packed(row), "column": "camera" } },
        }));
    }
    if info.name == "Mesh" {
        sections.push(crate::variants::section(read, Handle::from_row(row)));
    }
    if info.name == "Asset" {
        can_add.push(json!({ "table": "MaterialVariant", "label": "Material Variant", "new": {} }));
        sections.push(crate::extensions::section(read, packed(row)));
    }
    sections[0]["addable"] = Value::Array(can_add);
    Value::Array(sections)
}

fn table_arg<'a>(
    read: &'a impl Read,
    args: &Value,
    key: &str,
) -> Result<TableInfo<'a>, CommandError> {
    let name = args
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| CommandError::InvalidArguments(format!("`{key}` must be a table name")))?;
    read.schema()
        .find(|t| t.name == name && t.class == TableClass::Authored)
        .ok_or_else(|| CommandError::InvalidArguments(format!("no document table {name}")))
}

fn id_arg(value: Option<&Value>, what: &str) -> Result<RowRef, CommandError> {
    let id = match value {
        Some(Value::Object(map)) => map.get("$id"),
        other => other,
    };
    id.and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
        .map(unpacked)
        .ok_or_else(|| CommandError::InvalidArguments(format!("`{what}` must be a row")))
}

/// Adds a row to a table attached to an object: an extension to a material, a flag to a node.
struct AddComponent;

impl Command for AddComponent {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "object.add_component",
            label: "Add Component",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let info = table_arg(tx, args, "table")?;
        let (id, name) = (info.id, info.name);
        let owner = id_arg(args.get("owner"), "owner")?;
        let owner_table = reference_target(tx, &info.columns[0])
            .filter(|&owner| owner_column(tx, &info, owner))
            .ok_or_else(|| {
                CommandError::InvalidArguments(format!("{name} isn't attached to anything"))
            })?;
        if !attached_rows(tx, &info, owner_table, owner).is_empty() {
            return Err(CommandError::InvalidArguments(format!(
                "it has {name} already"
            )));
        }
        if !addable(&info) {
            return Err(CommandError::InvalidArguments(format!(
                "{name} can't be added"
            )));
        }
        let dynamic = info.dynamic;
        if !dynamic {
            insert_component(tx, name, owner).expect("addable document tables are listed");
            return Ok(());
        }
        let row = tx.insert_dynamic(id).map_err(store)?;
        tx.set_dynamic(
            id,
            row,
            0,
            &Dynamic::Handle {
                table: owner_table,
                id: packed(owner),
            },
        )
        .map_err(store)
    }
}

/// Removes a row attached to an object.
struct RemoveComponent;

impl Command for RemoveComponent {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "object.remove_component",
            label: "Remove Component",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let info = table_arg(tx, args, "table")?;
        let id = info.id;
        let row = id_arg(args.get("row"), "row")?;
        tx.delete_row(id, row).map_err(store)
    }
}

fn store(error: mishmesh_store::StoreError) -> CommandError {
    CommandError::InvalidArguments(error.to_string())
}

/// Copies a row of any table.
fn copy_row(tx: &mut Transaction<'_>, table: TableId, row: RowRef) -> Result<RowRef, CommandError> {
    tx.copy_row(table, row).map_err(store)
}

/// Copies a row and, recursively, the rows attached to it (pointing the copies at the copy).
pub(crate) fn copy_with_attached(
    tx: &mut Transaction<'_>,
    table: TableId,
    row: RowRef,
) -> Result<RowRef, CommandError> {
    copy_recording(tx, table, row, &mut Vec::new())
}

/// [`copy_with_attached`], adding every row it makes to `made` (the copy first).
pub(crate) fn copy_recording(
    tx: &mut Transaction<'_>,
    table: TableId,
    row: RowRef,
    made: &mut Vec<(TableId, RowRef)>,
) -> Result<RowRef, CommandError> {
    let copy = copy_row(tx, table, row)?;
    made.push((table, copy));
    let name = tx
        .schema()
        .find(|t| t.id == table)
        .map(|t| t.name)
        .unwrap_or_default();
    let others: Vec<(TableId, Vec<RowRef>)> = tx
        .schema()
        .filter(|t| t.class == TableClass::Authored)
        .map(|t| (t.id, attached_rows(tx, &t, name, row)))
        .filter(|(_, rows)| !rows.is_empty())
        .collect();
    for (other, rows) in others {
        for attached in rows {
            let attached_copy = copy_recording(tx, other, attached, made)?;
            tx.set_dynamic(
                other,
                attached_copy,
                0,
                &Dynamic::Handle {
                    table: name,
                    id: packed(copy),
                },
            )
            .map_err(store)?;
        }
    }
    Ok(copy)
}

/// Gives one user of a shared component its own copy (Blender's "Make Single User").
struct MakeSingleUser;

impl Command for MakeSingleUser {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "object.make_single_user",
            label: "Make Single User",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        let info = table_arg(tx, args, "table")?;
        let (table, table_name) = (info.id, info.name);
        let row = id_arg(args.get("row"), "row")?;
        let user = args
            .get("user")
            .ok_or_else(|| CommandError::InvalidArguments("`user` is required".into()))?;
        let user_info = table_arg(tx, user, "table")?;
        let user_table = user_info.id;
        let user_row = id_arg(user.get("row"), "user row")?;
        let column_name = user.get("column").and_then(Value::as_str).unwrap_or("");
        let column = user_info
            .columns
            .iter()
            .position(|c| c.name() == column_name)
            .ok_or_else(|| CommandError::InvalidArguments(format!("no column {column_name}")))?
            as u16;
        if tx.reflect(user_table, user_row, column).map_err(store)?
            != (Dynamic::Handle {
                table: table_name,
                id: packed(row),
            })
        {
            return Err(CommandError::InvalidArguments(
                "the user doesn't use that component".into(),
            ));
        }
        let copy = copy_with_attached(tx, table, row)?;
        tx.set_dynamic(
            user_table,
            user_row,
            column,
            &Dynamic::Handle {
                table: table_name,
                id: packed(copy),
            },
        )
        .map_err(store)
    }
}

pub(crate) fn register(registry: &mut Registry) {
    registry.register(AddComponent);
    registry.register(RemoveComponent);
    registry.register(MakeSingleUser);
    registry.register(NewObject);
}

/// Root-level objects `object.new` makes, with sensible defaults.
const CREATABLE: &[&str] = &[
    "Scene",
    "Shape",
    "PhysicsMaterial",
    "CollisionFilter",
    "PhysicsJoint",
    "Material",
    "Texture",
    "Sampler",
    "Camera",
    "Light",
    "MaterialVariant",
];

/// The position of `info`'s column `name` (0 if it has none).
fn column_index(info: &TableInfo<'_>, name: &str) -> u16 {
    info.columns
        .iter()
        .position(|c| c.name() == name)
        .unwrap_or(0) as u16
}

/// Whether `object.new` can make rows of `table`.
fn creatable(table: &str) -> bool {
    CREATABLE.contains(&table)
}

/// A name no row of `table` has: `base`, else `base 2`, `base 3`, …
pub(crate) fn fresh_name(read: &impl Read, table: &str, base: &str) -> String {
    let Some(info) = read.schema().find(|t| t.name == table) else {
        return base.to_owned();
    };
    let taken: Vec<String> = read
        .rows_of(info.id)
        .filter_map(|row| name_of(read, &info, row))
        .collect();
    std::iter::once(base.to_owned())
        .chain((2..).map(|n| format!("{base} {n}")))
        .find(|name| !taken.contains(name))
        .expect("some number is free")
}

/// The MIME type of PNG or JPEG bytes, the image formats core glTF allows, or of WebP bytes
/// (`EXT_texture_webp`).
fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// `value` with `leaf` at `path` within it; a missing structured value (an empty texture slot)
/// starts as an empty map.
fn with_at(value: Dynamic, path: &[String], leaf: Dynamic) -> Result<Dynamic, CommandError> {
    let Some((first, rest)) = path.split_first() else {
        return Ok(leaf);
    };
    let mut fields = match value {
        Dynamic::Map(fields) => fields,
        Dynamic::None => Vec::new(),
        _ => {
            return Err(CommandError::InvalidArguments(format!(
                "no field {first} to assign to"
            )));
        }
    };
    match fields.iter_mut().find(|(k, _)| k == first) {
        Some((_, v)) => *v = with_at(std::mem::take(v), rest, leaf)?,
        None => fields.push((first.clone(), with_at(Dynamic::None, rest, leaf)?)),
    }
    Ok(Dynamic::Map(fields))
}

/// Makes a root-level object and assigns it, as one undo step:
///
/// ```json
/// {"table": "Material", "name": "Brass",
///  "assign": {"table": "Primitive", "row": id, "column": "material"}}
/// {"table": "Texture", "image": {"data": "<base64 PNG, JPEG or WebP>", "name": "wood"},
///  "assign": {"table": "Material", "row": id, "column": "base_color_texture", "path": ["texture"]}}
/// {"table": "Light", "link": {"table": "NodeLight", "owner": node id}}
/// ```
///
/// `table` is one of Scene, Material, Texture (with its image, embedded; a WebP one as its
/// `EXT_texture_webp` source), Sampler, Camera or Light. The
/// name defaults to the table's, numbered if taken. `assign` sets a reference column, or a field
/// within one by `path` (an empty texture slot gets a texture reference); `link` gives a node
/// that has none the new light. Both are optional.
pub(crate) struct NewObject;

impl Command for NewObject {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "object.new",
            label: "New Object",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, args: &Value) -> Result<(), CommandError> {
        use mishmesh_document as doc;
        let table = args
            .get("table")
            .and_then(Value::as_str)
            .ok_or_else(|| CommandError::InvalidArguments("`table` must be a name".into()))?;
        if !creatable(table) {
            return Err(CommandError::InvalidArguments(format!(
                "object.new makes {}, not {table}",
                CREATABLE.join(", ")
            )));
        }
        let given = args.get("name").and_then(Value::as_str);
        let row = match table {
            "Scene" => {
                let name = Some(fresh_name(tx, table, given.unwrap_or("Scene")));
                tx.insert_row(doc::Scene {
                    name,
                    ..Default::default()
                })
                .row()
            }
            "Shape" => {
                let name = Some(fresh_name(tx, table, given.unwrap_or("Shape")));
                tx.insert_row(doc::Shape {
                    name,
                    ..Default::default()
                })
                .row()
            }
            "PhysicsMaterial" => {
                let name = Some(fresh_name(tx, table, given.unwrap_or("Physics Material")));
                tx.insert_row(doc::PhysicsMaterial {
                    name,
                    ..Default::default()
                })
                .row()
            }
            "CollisionFilter" => {
                let name = Some(fresh_name(tx, table, given.unwrap_or("Collision Filter")));
                tx.insert_row(doc::CollisionFilter {
                    name,
                    ..Default::default()
                })
                .row()
            }
            "PhysicsJoint" => {
                let name = Some(fresh_name(tx, table, given.unwrap_or("Joint")));
                tx.insert_row(doc::PhysicsJoint {
                    name,
                    ..Default::default()
                })
                .row()
            }
            "Material" => {
                let name = Some(fresh_name(tx, table, given.unwrap_or("Material")));
                tx.insert_row(doc::Material {
                    name,
                    ..Default::default()
                })
                .row()
            }
            "Sampler" => {
                let name = Some(fresh_name(tx, table, given.unwrap_or("Sampler")));
                tx.insert_row(doc::Sampler {
                    name,
                    ..Default::default()
                })
                .row()
            }
            "Camera" => {
                let name = Some(fresh_name(tx, table, given.unwrap_or("Camera")));
                tx.insert_row(doc::Camera {
                    name,
                    ..Default::default()
                })
                .row()
            }
            "MaterialVariant" => {
                let name = Some(fresh_name(tx, table, given.unwrap_or("Variant")));
                tx.insert_row(doc::MaterialVariant {
                    name,
                    ..Default::default()
                })
                .row()
            }
            "Light" => {
                let name = Some(fresh_name(tx, table, given.unwrap_or("Light")));
                tx.insert_row(doc::Light {
                    name,
                    ..Default::default()
                })
                .row()
            }
            _ => {
                let image = args.get("image").ok_or_else(|| {
                    CommandError::InvalidArguments("a new texture needs an `image`".into())
                })?;
                let bytes = image
                    .get("data")
                    .and_then(Value::as_str)
                    .and_then(mishmesh_gltf::base64_decode)
                    .ok_or_else(|| {
                        CommandError::InvalidArguments("`image.data` must be base64".into())
                    })?;
                let mime = image_mime(&bytes).ok_or_else(|| {
                    CommandError::InvalidArguments("images must be PNG, JPEG or WebP".into())
                })?;
                let base = given
                    .or_else(|| image.get("name").and_then(Value::as_str))
                    .unwrap_or("Texture");
                let source = tx.insert_row(doc::Image {
                    name: Some(fresh_name(tx, "Image", base)),
                    mime_type: Some(mime.to_owned()),
                    data: std::sync::Arc::new(bytes),
                    ..Default::default()
                });
                let name = Some(fresh_name(tx, table, base));
                // WebP is the texture's `EXT_texture_webp` source, not its core one.
                let webp = mime == "image/webp";
                let texture = tx.insert_row(doc::Texture {
                    name,
                    source: (!webp).then_some(source),
                    ..Default::default()
                });
                if webp {
                    tx.insert_row(doc::TextureWebp {
                        texture: Some(texture),
                        source: Some(source),
                    });
                }
                texture.row()
            }
        };
        let handle = Dynamic::Handle {
            table: info_name(tx, table),
            id: packed(row),
        };

        if let Some(assign) = args.get("assign") {
            let owner = table_arg(tx, assign, "table")?;
            let owner_row = id_arg(assign.get("row"), "assign.row")?;
            let column = assign
                .get("column")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    CommandError::InvalidArguments("`assign.column` must be a name".into())
                })?;
            let index = owner
                .columns
                .iter()
                .position(|c| c.name() == column)
                .ok_or_else(|| {
                    CommandError::InvalidArguments(format!("{} has no column {column}", owner.name))
                })? as u16;
            if owner.indexes.iter().any(|i| i.column() == index) {
                return Err(CommandError::InvalidArguments(format!(
                    "{}.{column} isn't assigned this way",
                    owner.name
                )));
            }
            let owner = owner.id;
            let path: Vec<String> = assign
                .get("path")
                .and_then(Value::as_array)
                .map(|p| {
                    p.iter()
                        .filter_map(|s| s.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let current = tx.reflect(owner, owner_row, index).map_err(store)?;
            let value = with_at(current, &path, handle.clone())?;
            tx.set_dynamic(owner, owner_row, index, &value)
                .map_err(store)?;
        }

        if let Some(link) = args.get("link") {
            // The one link to an object `object.new` makes: a node's light. A node has at most
            // one (KHR_lights_punctual).
            if link.get("table").and_then(Value::as_str) != Some("NodeLight") || table != "Light" {
                return Err(CommandError::InvalidArguments(
                    "`link` joins a new Light to a node through NodeLight".into(),
                ));
            }
            let node: Handle<doc::Node> =
                Handle::from_row(id_arg(link.get("owner"), "link.owner")?);
            if !tx.contains(node) {
                return Err(CommandError::Stale("that node no longer exists".into()));
            }
            if tx.rows_by(doc::NodeLight::NODE, node).next().is_some() {
                return Err(CommandError::InvalidArguments(
                    "the node has a light already".into(),
                ));
            }
            tx.insert_row(doc::NodeLight {
                node: Some(node),
                light: Some(Handle::from_row(row)),
            });
        }
        Ok(())
    }
}

/// The content browser's collections: glTF's root-level object lists ("children of the root"),
/// each with its objects' titles and user counts, as JSON
/// `[{"table", "label", "items": [{"row", "title", "users"}]}]`. Scenes say which is the
/// default (`"default": true`) instead of their users, and animations their `"duration"` in
/// seconds and how many `"channels"` they have. Nodes come as trees, each node after its
/// parent and its children in order, with its `"parent"` (`null` for a root) and how many
/// `"children"` it has, for browsing them as folders.
pub fn assets(read: &impl Read) -> Value {
    use mishmesh_document::{Asset, Node, Scene};
    const COLLECTIONS: &[(&str, &str)] = &[
        ("Scene", "Scenes"),
        ("Node", "Nodes"),
        ("Mesh", "Meshes"),
        ("Material", "Materials"),
        ("Texture", "Textures"),
        ("Image", "Images"),
        ("Sampler", "Samplers"),
        ("Camera", "Cameras"),
        ("Light", "Lights"),
        ("Skin", "Skins"),
        ("Animation", "Animations"),
        ("MaterialVariant", "Material variants"),
        ("Shape", "Shapes"),
        ("PhysicsMaterial", "Physics materials"),
        ("CollisionFilter", "Collision filters"),
        ("PhysicsJoint", "Joints"),
        ("XmpPacket", "Metadata packets"),
    ];
    let mut collections = Vec::new();
    for &(table, collection) in COLLECTIONS {
        let Some(info) = read.schema().find(|t| t.name == table) else {
            continue;
        };
        if table == "Scene" {
            let default = read
                .rows::<Asset>()
                .next()
                .and_then(|asset| *read.get(Asset::DEFAULT_SCENE, asset).ok()?);
            let items: Vec<Value> = read
                .rows::<Scene>()
                .enumerate()
                .map(|(index, scene)| {
                    json!({
                        "row": packed(scene.row()),
                        "title": name_of(read, &info, scene.row())
                            .unwrap_or_else(|| format!("Scene {index}")),
                        "default": default == Some(scene),
                    })
                })
                .collect();
            collections.push(json!({ "table": table, "label": collection, "items": items }));
            continue;
        }
        if table == "Animation" {
            // Nothing refers to an animation; it plays on its own, so it shows its length and
            // channels rather than as unused.
            use mishmesh_document::{Animation, AnimationChannel};
            let items: Vec<Value> = read
                .rows::<Animation>()
                .enumerate()
                .map(|(index, animation)| {
                    json!({
                        "row": packed(animation.row()),
                        "title": name_of(read, &info, animation.row())
                            .unwrap_or_else(|| format!("Animation {index}")),
                        "duration": crate::anim::duration(read, animation),
                        "channels": read.rows_by(AnimationChannel::ANIMATION, animation).count(),
                    })
                })
                .collect();
            collections.push(json!({ "table": table, "label": collection, "items": items }));
            continue;
        }
        if table == "Node" {
            let mut items = Vec::new();
            let mut stack: Vec<(Handle<Node>, Option<Handle<Node>>)> = read
                .rows::<Node>()
                .filter(|&node| read.get(Node::PARENT, node).is_ok_and(|p| p.is_none()))
                .map(|node| (node, None))
                .collect();
            stack.reverse();
            while let Some((node, parent)) = stack.pop() {
                let children = read.rows_by_ordered(Node::PARENT, node, Node::ORDER);
                items.push(json!({
                    "row": packed(node.row()),
                    "title": name_of(read, &info, node.row())
                        .unwrap_or_else(|| format!("Node {}", items.len())),
                    "parent": parent.map(|p| packed(p.row())),
                    "children": children.len(),
                }));
                stack.extend(children.into_iter().rev().map(|child| (child, Some(node))));
            }
            collections.push(json!({ "table": table, "label": collection, "items": items }));
            continue;
        }
        let items: Vec<Value> = read
            .rows_of(info.id)
            .enumerate()
            .map(|(index, row)| {
                json!({
                    "row": packed(row),
                    "title": name_of(read, &info, row)
                        .unwrap_or_else(|| format!("{} {index}", label(info.name))),
                    "users": users(read, table, row),
                })
            })
            .collect();
        collections.push(json!({ "table": table, "label": collection, "items": items }));
    }
    Value::Array(collections)
}
