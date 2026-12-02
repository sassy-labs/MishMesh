//! Reflection for bindings (ADR-0014): reflected values as JSON, and `table.set`, the one command
//! that sets any simple column of any document table.
//!
//! In JSON, a handle is `{"$table": "Node", "$id": <packed id>}` (the id may be a decimal string,
//! for JSON libraries that only have doubles), and bulk data is `{"$data": <kind>, ...summary}`,
//! which can't be set.

use mishmesh_store::{Dynamic, Read, RowRef, StoreError, TableClass, TableId, Transaction};
use serde_json::{Map, Value};

use crate::command::{Command, CommandError, CommandInfo, Context, Registry};

/// A reflected value as JSON.
pub fn to_json(value: &Dynamic) -> Value {
    match value {
        Dynamic::None => Value::Null,
        Dynamic::Bool(b) => Value::Bool(*b),
        Dynamic::Int(i) => Value::from(*i),
        Dynamic::Float(f) => serde_json::Number::from_f64(*f).map_or(Value::Null, Value::Number),
        Dynamic::String(s) => Value::String(s.clone()),
        Dynamic::List(items) => Value::Array(items.iter().map(to_json).collect()),
        Dynamic::Map(fields) => Value::Object(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), to_json(v)))
                .collect(),
        ),
        Dynamic::Handle { table, id } => {
            let mut map = Map::new();
            map.insert("$table".into(), Value::String((*table).to_owned()));
            map.insert("$id".into(), Value::from(*id));
            Value::Object(map)
        }
        Dynamic::Data { kind, summary } => {
            let mut map = Map::new();
            map.insert("$data".into(), Value::String((*kind).to_owned()));
            for (k, v) in summary {
                map.insert(k.clone(), to_json(v));
            }
            Value::Object(map)
        }
    }
}

/// A JSON value as a dynamic one; handles name their table, which must exist in `read`.
pub fn from_json(read: &impl Read, value: &Value) -> Result<Dynamic, CommandError> {
    Ok(match value {
        Value::Null => Dynamic::None,
        Value::Bool(b) => Dynamic::Bool(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Dynamic::Int(i),
            None => Dynamic::Float(n.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(s) => Dynamic::String(s.clone()),
        Value::Array(items) => Dynamic::List(
            items
                .iter()
                .map(|v| from_json(read, v))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(map) if map.contains_key("$table") => {
            let name = map["$table"].as_str().unwrap_or_default();
            let table = read
                .schema()
                .find(|t| t.name == name)
                .ok_or_else(|| CommandError::InvalidArguments(format!("no table {name}")))?;
            let id = map.get("$id");
            let id = id
                .and_then(Value::as_u64)
                .or_else(|| id?.as_str()?.parse().ok())
                .ok_or_else(|| CommandError::InvalidArguments("a handle needs an $id".into()))?;
            // Only rows that exist: a handle to nothing would dangle in the document.
            let live = read
                .rows_of(table.id)
                .any(|r| (u64::from(r.index) << 32 | u64::from(r.generation)) == id);
            if !live {
                return Err(CommandError::InvalidArguments(format!(
                    "{name} has no row {id}"
                )));
            }
            Dynamic::Handle {
                table: table.name,
                id,
            }
        }
        Value::Object(map) if map.contains_key("$data") => {
            return Err(CommandError::InvalidArguments(
                "bulk data can't be set from a value".into(),
            ));
        }
        Value::Object(map) => Dynamic::Map(
            map.iter()
                .map(|(k, v)| Ok((k.clone(), from_json(read, v)?)))
                .collect::<Result<_, CommandError>>()?,
        ),
    })
}

pub(crate) fn register(registry: &mut Registry) {
    registry.register(SetValue);
    registry.register(InsertRow);
    registry.register(DeleteRow);
}

/// The table named in `args["table"]`, which must be one defined at run time.
fn extension_table(tx: &Transaction<'_>, args: &Value) -> Result<TableId, CommandError> {
    let name = args
        .get("table")
        .and_then(Value::as_str)
        .ok_or_else(|| CommandError::InvalidArguments("`table` must be a name".into()))?;
    let table = tx
        .schema()
        .find(|t| t.name == name)
        .ok_or_else(|| CommandError::InvalidArguments(format!("no table {name}")))?;
    if !table.dynamic {
        return Err(CommandError::InvalidArguments(format!(
            "{name} is a core table; its own commands add and delete rows"
        )));
    }
    Ok(table.id)
}

fn row_arg(args: &Value) -> Result<RowRef, CommandError> {
    let row = args.get("row");
    let row = row
        .and_then(Value::as_u64)
        .or_else(|| row?.as_str()?.parse().ok())
        .ok_or_else(|| CommandError::InvalidArguments("`row` must be a row id".into()))?;
    Ok(RowRef {
        index: (row >> 32) as u32,
        generation: row as u32,
    })
}

fn store_error(error: StoreError) -> CommandError {
    match error {
        StoreError::StaleHandle { .. } => error.into(),
        other => CommandError::InvalidArguments(other.to_string()),
    }
}

/// Adds a row to a table defined at run time (ADR-0015): `{"table": "ext.Tags", "values":
/// {"tag": "red", ...}}`; columns not given keep their defaults.
struct InsertRow;

impl Command for InsertRow {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "table.insert",
            label: "Add Row",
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
        let table = extension_table(tx, args)?;
        let row = tx.insert_dynamic(table).map_err(store_error)?;
        let empty = Map::new();
        let values = match args.get("values") {
            None => &empty,
            Some(Value::Object(map)) => map,
            Some(_) => {
                return Err(CommandError::InvalidArguments(
                    "`values` must be an object".into(),
                ));
            }
        };
        for (name, value) in values {
            let info = tx.schema().find(|t| t.id == table).expect("live table");
            let column = info
                .columns
                .iter()
                .position(|c| c.name() == name)
                .ok_or_else(|| {
                    CommandError::InvalidArguments(format!("{} has no column {name}", info.name))
                })? as u16;
            let value = from_json(tx, value)?;
            tx.set_dynamic(table, row, column, &value)
                .map_err(store_error)?;
        }
        Ok(())
    }
}

/// Deletes a row of a table defined at run time: `{"table": "ext.Tags", "row": <packed id>}`.
struct DeleteRow;

impl Command for DeleteRow {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "table.delete",
            label: "Delete Row",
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
        let table = extension_table(tx, args)?;
        tx.delete_row(table, row_arg(args)?).map_err(store_error)
    }
}

/// Sets one column of one row from a JSON value: `{"table": "Node", "row": <packed id>,
/// "column": "name", "value": …}`. Only document (authored) tables, and not foreign keys that
/// shape the document (indexed columns, such as a node's parent), which their own commands own.
/// A column the active animation animates (through an animation pointer) gets a key at the
/// current frame instead, as the animation would otherwise show its own value over the edit.
struct SetValue;

impl Command for SetValue {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "table.set",
            label: "Set Value",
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
        let text = |key: &str| {
            args.get(key)
                .and_then(Value::as_str)
                .ok_or_else(|| CommandError::InvalidArguments(format!("`{key}` must be a name")))
        };
        let (table_name, column_name) = (text("table")?, text("column")?);
        let table = tx
            .schema()
            .find(|t| t.name == table_name)
            .ok_or_else(|| CommandError::InvalidArguments(format!("no table {table_name}")))?;
        if table.class != TableClass::Authored {
            return Err(CommandError::InvalidArguments(format!(
                "{table_name} isn't document data"
            )));
        }
        let column = table
            .columns
            .iter()
            .position(|c| c.name() == column_name)
            .ok_or_else(|| {
                CommandError::InvalidArguments(format!("{table_name} has no column {column_name}"))
            })? as u16;
        if table.indexes.iter().any(|index| index.column() == column) {
            return Err(CommandError::InvalidArguments(format!(
                "{table_name}.{column_name} is set by its own commands"
            )));
        }
        let id = table.id;
        let row = row_arg(args)?;
        let value = from_json(tx, args.get("value").unwrap_or(&Value::Null))?;
        // A property the active animation animates is keyed at the current frame instead.
        if crate::sheet::key_column(tx, id, row, column_name, &value)? {
            return Ok(());
        }
        tx.set_dynamic(id, row, column, &value).map_err(store_error)
    }
}
