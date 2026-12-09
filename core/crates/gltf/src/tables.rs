//! Tables defined at run time (ADR-0015), saved in the private `MISHMESH_tables` root extension:
//!
//! ```json
//! "MISHMESH_tables": { "tables": [{
//!   "name": "ext.Tags",
//!   "columns": [{ "name": "node", "type": "ref", "table": "Node", "cascade": true },
//!               { "name": "tag", "type": "string" }],
//!   "rows": [[0, "red"], [0, "big"]]
//! }] }
//! ```
//!
//! Column types are `bool`, `int`, `float`, `string`, `ref` (with `table` and `cascade`),
//! `floats`, `vector` (with `size`) and `json`. Rows list their values in column order. A
//! reference is the glTF index of a node, mesh, material and the like, or the position of a row in
//! another saved table, or `null`. Only authored tables are saved. A table that doesn't parse is
//! skipped, like other data from extensions this file doesn't understand.

use std::collections::HashMap;

use mishmesh_store::{
    ColumnKind, Dynamic, Hint, Read, Reflect, RowRef, Store, TableClass, TableId, TableSpec,
    Transaction,
};
use serde_json::{Map, Value, json};

/// The root extension (see the module docs).
pub const TABLES: &str = "MISHMESH_tables";

/// glTF objects a saved reference can point at, by table name: row → index in the file.
pub(crate) type CoreIndices = HashMap<&'static str, HashMap<RowRef, u32>>;

/// The extension object for every authored table defined at run time, or `None` if there are
/// none.
pub(crate) fn export(read: &impl Read, core: &CoreIndices) -> Option<Value> {
    let tables: Vec<_> = read
        .schema()
        .filter(|t| t.dynamic && t.class == TableClass::Authored)
        .collect();
    if tables.is_empty() {
        return None;
    }
    // Each saved table's rows by position, for references between them.
    let positions: HashMap<&str, HashMap<RowRef, u32>> = tables
        .iter()
        .map(|t| {
            let rows = read
                .rows_of(t.id)
                .enumerate()
                .map(|(i, r)| (r, i as u32))
                .collect();
            (t.name, rows)
        })
        .collect();
    let saved: Vec<Value> = tables
        .iter()
        .map(|t| {
            let columns: Vec<Value> = t
                .columns
                .iter()
                .map(|c| {
                    let mut column = kind_json(c.kind().expect("run-time columns have types"));
                    column.insert("name".into(), c.name().into());
                    if let Some(hint) = c.hint() {
                        column.insert("hint".into(), hint_json(hint));
                    }
                    Value::Object(column)
                })
                .collect();
            let rows: Vec<Value> = read
                .rows_of(t.id)
                .map(|row| {
                    Value::Array(
                        (0..t.columns.len() as u16)
                            .map(|c| {
                                let value = read.reflect(t.id, row, c).expect("live row");
                                match value {
                                    Dynamic::Handle { table, id } => {
                                        let row = RowRef {
                                            index: (id >> 32) as u32,
                                            generation: id as u32,
                                        };
                                        core.get(table)
                                            .or_else(|| positions.get(table))
                                            .and_then(|m| m.get(&row))
                                            .map_or(Value::Null, |&i| i.into())
                                    }
                                    other => serde_json::Value::from_dynamic(&other)
                                        .unwrap_or(Value::Null),
                                }
                            })
                            .collect(),
                    )
                })
                .collect();
            json!({ "name": t.name, "columns": columns, "rows": rows })
        })
        .collect();
    Some(json!({ "tables": saved }))
}

/// A column's hint as saved: `"color"`, `"angle"`, `"index"`, `"optional"` or
/// `{"choices": [...]}`.
fn hint_json(hint: &Hint) -> Value {
    match hint {
        Hint::Color => "color".into(),
        Hint::Angle => "angle".into(),
        Hint::Index => "index".into(),
        Hint::Optional => "optional".into(),
        Hint::Choices(choices) => json!({ "choices": choices.as_ref() }),
    }
}

fn hint_from_json(value: &Value) -> Option<Hint> {
    Some(match value {
        Value::String(name) => match name.as_str() {
            "color" => Hint::Color,
            "angle" => Hint::Angle,
            "index" => Hint::Index,
            "optional" => Hint::Optional,
            _ => return None,
        },
        Value::Object(object) => Hint::Choices(
            object
                .get("choices")?
                .as_array()?
                .iter()
                .map(|c| c.as_str().map(str::to_owned))
                .collect::<Option<_>>()?,
        ),
        _ => return None,
    })
}

fn kind_json(kind: &ColumnKind) -> Map<String, Value> {
    let mut map = Map::new();
    let name = match kind {
        ColumnKind::Bool => "bool",
        ColumnKind::Int => "int",
        ColumnKind::Float => "float",
        ColumnKind::String => "string",
        ColumnKind::Ref { table, cascade } => {
            map.insert("table".into(), table.clone().into());
            map.insert("cascade".into(), (*cascade).into());
            "ref"
        }
        ColumnKind::Floats => "floats",
        ColumnKind::Vector(size) => {
            map.insert("size".into(), (*size).into());
            "vector"
        }
        ColumnKind::Json => "json",
    };
    map.insert("type".into(), name.into());
    map
}

fn kind_from_json(column: &Value) -> Option<ColumnKind> {
    Some(match column.get("type")?.as_str()? {
        "bool" => ColumnKind::Bool,
        "int" => ColumnKind::Int,
        "float" => ColumnKind::Float,
        "string" => ColumnKind::String,
        "ref" => ColumnKind::Ref {
            table: column.get("table")?.as_str()?.to_owned(),
            cascade: column
                .get("cascade")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        "floats" => ColumnKind::Floats,
        "vector" => ColumnKind::Vector(u32::try_from(column.get("size")?.as_u64()?).ok()?),
        "json" => ColumnKind::Json,
        _ => return None,
    })
}

/// A saved table, defined in the store and waiting for its rows.
pub(crate) struct Saved {
    id: TableId,
    columns: Vec<(u16, ColumnKind)>,
    rows: Vec<Vec<Value>>,
}

/// Defines the saved tables in `store`, before the import's transaction, whatever order they were
/// saved in.
pub(crate) fn define(store: &mut Store, extension: &Value) -> Vec<Saved> {
    let parsed: Vec<(TableSpec, Vec<Vec<Value>>)> = extension
        .get("tables")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|table| {
            let name = table.get("name")?.as_str()?.to_owned();
            let saved = table.get("columns")?.as_array()?;
            let columns = saved
                .iter()
                .map(|c| Some((c.get("name")?.as_str()?.to_owned(), kind_from_json(c)?)))
                .collect::<Option<Vec<_>>>()?;
            // The file's hints, for columns whose extension (if it defined the table already)
            // gave none: an extension's own presentation wins over an older file's.
            let existing = store.schema().find(|t| t.name == name);
            let hints = saved
                .iter()
                .filter_map(|c| {
                    let column = c.get("name")?.as_str()?;
                    let hinted = existing.as_ref().is_some_and(|t| {
                        t.columns
                            .iter()
                            .any(|d| d.name() == column && d.hint().is_some())
                    });
                    (!hinted).then_some((column.to_owned(), hint_from_json(c.get("hint")?)?))
                })
                .collect();
            let rows = table
                .get("rows")?
                .as_array()?
                .iter()
                .map(|r| r.as_array().filter(|r| r.len() == columns.len()).cloned())
                .collect::<Option<Vec<_>>>()?;
            Some((
                TableSpec {
                    name,
                    class: TableClass::Authored,
                    columns,
                    hints,
                },
                rows,
            ))
        })
        .collect();
    // Tables whose references to other saved tables point at tables already defined go first,
    // so each keeps its saved column order. Tables referencing each other in a cycle can't: the
    // first left over is defined without those references, which the full definition below adds.
    let saved_names: Vec<&str> = parsed.iter().map(|(s, _)| s.name.as_str()).collect();
    let mut defined: Vec<&str> = Vec::new();
    while defined.len() < parsed.len() {
        let ready = parsed.iter().find(|(spec, _)| {
            !defined.contains(&spec.name.as_str())
                && spec.columns.iter().all(|(_, kind)| match kind {
                    ColumnKind::Ref { table, .. } => {
                        table == &spec.name
                            || !saved_names.contains(&table.as_str())
                            || defined.contains(&table.as_str())
                    }
                    _ => true,
                })
        });
        let (spec, partial) = match ready {
            Some((spec, _)) => (spec, None),
            None => {
                let (spec, _) = parsed
                    .iter()
                    .find(|(spec, _)| !defined.contains(&spec.name.as_str()))
                    .expect("some table is left");
                let mut first = spec.clone();
                first.columns.retain(|(_, kind)| match kind {
                    ColumnKind::Ref { table, .. } => {
                        table == &spec.name
                            || defined.contains(&table.as_str())
                            || !saved_names.contains(&table.as_str())
                    }
                    _ => true,
                });
                (spec, Some(first))
            }
        };
        let _ = store.define_table(partial.as_ref().unwrap_or(spec));
        defined.push(spec.name.as_str());
    }
    parsed
        .into_iter()
        .filter_map(|(spec, rows)| {
            let id = store.define_table(&spec).ok()?;
            let info = store.schema().find(|t| t.id == id)?;
            let columns = spec
                .columns
                .iter()
                .map(|(name, kind)| {
                    let index = info.columns.iter().position(|c| c.name() == name)? as u16;
                    Some((index, kind.clone()))
                })
                .collect::<Option<Vec<_>>>()?;
            Some(Saved { id, columns, rows })
        })
        .collect()
}

/// Inserts the saved rows, inside the import's transaction, once the glTF objects exist. A fresh
/// import inserts each glTF array's objects in order, so a core table's rows in slot order are its
/// objects in file order.
pub(crate) fn insert(tx: &mut Transaction<'_>, saved: &[Saved]) {
    let mut core_rows: HashMap<String, Vec<RowRef>> = HashMap::new();
    for table in saved {
        for (_, kind) in &table.columns {
            if let ColumnKind::Ref { table: target, .. } = kind
                && let Some(info) = tx.schema().find(|t| t.name == target && !t.dynamic)
            {
                let id = info.id;
                core_rows
                    .entry(target.clone())
                    .or_insert_with(|| tx.rows_of(id).collect());
            }
        }
    }
    let rows: Vec<Vec<RowRef>> = saved
        .iter()
        .map(|table| {
            (0..table.rows.len())
                .filter_map(|_| tx.insert_dynamic(table.id).ok())
                .collect()
        })
        .collect();
    let by_name: HashMap<&str, &Vec<RowRef>> = saved
        .iter()
        .zip(&rows)
        .map(|(table, rows)| {
            let name = tx
                .schema()
                .find(|t| t.id == table.id)
                .expect("defined")
                .name;
            (name, rows)
        })
        .collect();
    for (table, inserted) in saved.iter().zip(&rows) {
        for (values, &row) in table.rows.iter().zip(inserted) {
            for (value, (column, kind)) in values.iter().zip(&table.columns) {
                let dynamic = match (kind, value) {
                    (ColumnKind::Ref { table: target, .. }, Value::Number(n)) => {
                        let Some(i) = n.as_u64() else { continue };
                        let Some(target_rows) = by_name
                            .get(target.as_str())
                            .copied()
                            .or_else(|| core_rows.get(target))
                        else {
                            continue;
                        };
                        let Some(&target_row) = target_rows.get(i as usize) else {
                            continue;
                        };
                        let Some(table) = tx.schema().find(|t| t.name == target).map(|t| t.name)
                        else {
                            continue;
                        };
                        Dynamic::Handle {
                            table,
                            id: (u64::from(target_row.index) << 32)
                                | u64::from(target_row.generation),
                        }
                    }
                    (_, value) => value.reflect(),
                };
                // A value that doesn't fit its column keeps the default.
                let _ = tx.set_dynamic(table.id, row, *column, &dynamic);
            }
        }
    }
}
