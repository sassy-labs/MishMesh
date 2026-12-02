//! Tables defined at run time (ADR-0015), for extensions: registered by name, with typed columns
//! whose cells hold [`Dynamic`] values, checked on every write.

use crate::column::ColumnData;
use crate::handle::RowRef;
use crate::reflect::{Dynamic, ReflectError};
use crate::schema::{ColumnDef, IndexDef, TableClass};

/// The type of a column of a table defined at run time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ColumnKind {
    Bool,
    Int,
    Float,
    String,
    /// A row of the named table, or none. With `cascade`, deleting that row deletes this one.
    Ref {
        table: String,
        cascade: bool,
    },
    /// Any number of floats.
    Floats,
    /// Exactly this many floats.
    Vector(u32),
    /// Any value.
    Json,
}

impl ColumnKind {
    /// A new row's value.
    pub fn default_value(&self) -> Dynamic {
        match self {
            Self::Bool => Dynamic::Bool(false),
            Self::Int => Dynamic::Int(0),
            Self::Float => Dynamic::Float(0.0),
            Self::String => Dynamic::String(String::new()),
            Self::Ref { .. } | Self::Json => Dynamic::None,
            Self::Floats => Dynamic::List(Vec::new()),
            Self::Vector(n) => Dynamic::List(vec![Dynamic::Float(0.0); *n as usize]),
        }
    }

    /// The value as this column stores it (integers become floats where floats are expected), or
    /// why it doesn't fit. Whether a reference points at a live row is the store's to check.
    pub fn check(&self, value: &Dynamic) -> Result<Dynamic, ReflectError> {
        let float = |v: &Dynamic| match v {
            Dynamic::Float(f) => Ok(Dynamic::Float(*f)),
            Dynamic::Int(i) => Ok(Dynamic::Float(*i as f64)),
            other => Err(ReflectError::expected("a number", other)),
        };
        match (self, value) {
            (Self::Bool, Dynamic::Bool(_))
            | (Self::Int, Dynamic::Int(_))
            | (Self::String, Dynamic::String(_))
            | (Self::Ref { .. }, Dynamic::None) => Ok(value.clone()),
            (Self::Float, v) => float(v),
            (Self::Ref { table, .. }, Dynamic::Handle { table: t, .. }) if t == table => {
                Ok(value.clone())
            }
            (Self::Ref { table, .. }, other) => Err(ReflectError::expected(
                format!("a handle to {table} or none"),
                other,
            )),
            (Self::Floats, Dynamic::List(items)) => items
                .iter()
                .map(float)
                .collect::<Result<_, _>>()
                .map(Dynamic::List),
            (Self::Vector(n), Dynamic::List(items)) if items.len() == *n as usize => items
                .iter()
                .map(float)
                .collect::<Result<_, _>>()
                .map(Dynamic::List),
            (Self::Vector(n), other) => Err(ReflectError::expected(format!("{n} numbers"), other)),
            (Self::Json, Dynamic::Handle { .. } | Dynamic::Data { .. }) => {
                Err(ReflectError::expected("JSON", value))
            }
            (Self::Json, _) => Ok(value.clone()),
            (Self::Bool, other) => Err(ReflectError::expected("a bool", other)),
            (Self::Int, other) => Err(ReflectError::expected("an integer", other)),
            (Self::String, other) => Err(ReflectError::expected("a string", other)),
            (Self::Floats, other) => Err(ReflectError::expected("a list of numbers", other)),
        }
    }
}

/// A table definition for [`Store::define_table`](crate::Store::define_table).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableSpec {
    /// Contains a dot (`exporter.Settings`), so it never clashes with a core table.
    pub name: String,
    pub class: TableClass,
    pub columns: Vec<(String, ColumnKind)>,
    /// How columns are shown (ADR-0020), by name. Defining the table again updates the hints it
    /// names and keeps the others.
    pub hints: Vec<(String, crate::Hint)>,
}

/// The column definition for a run-time column: dynamic cells, and the type to check them by.
pub(crate) fn column_def(name: &'static str, kind: ColumnKind) -> ColumnDef {
    let mut def = ColumnDef::new::<Dynamic>(name);
    def.kind = Some(kind);
    def
}

/// The index over a reference column.
pub(crate) fn ref_index(column: u16) -> IndexDef {
    IndexDef {
        column,
        key: |column, index| match column
            .as_any()
            .downcast_ref::<ColumnData<Dynamic>>()
            .expect("run-time columns hold dynamic values")
            .get(index)
        {
            Dynamic::Handle { id, .. } => Some(RowRef {
                index: (id >> 32) as u32,
                generation: *id as u32,
            }),
            _ => None,
        },
    }
}

/// Leaks a name, as table and column names live as long as the store.
pub(crate) fn leak(name: &str) -> &'static str {
    Box::leak(name.to_owned().into_boxed_str())
}

/// Whether a class can be given to a run-time table.
pub(crate) fn allowed(class: TableClass) -> bool {
    matches!(class, TableClass::Authored | TableClass::Session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_checked_and_normalized() {
        assert_eq!(
            ColumnKind::Float.check(&Dynamic::Int(2)),
            Ok(Dynamic::Float(2.0))
        );
        assert_eq!(
            ColumnKind::Vector(2).check(&Dynamic::List(vec![Dynamic::Int(1), Dynamic::Float(2.5)])),
            Ok(Dynamic::List(vec![
                Dynamic::Float(1.0),
                Dynamic::Float(2.5)
            ]))
        );
        assert!(ColumnKind::Vector(3).check(&Dynamic::List(vec![])).is_err());
        assert!(ColumnKind::Int.check(&Dynamic::Float(1.0)).is_err());
        let node = ColumnKind::Ref {
            table: "Node".into(),
            cascade: true,
        };
        assert!(
            node.check(&Dynamic::Handle {
                table: "Mesh",
                id: 1
            })
            .is_err()
        );
        assert!(node.check(&Dynamic::None).is_ok());
        assert!(
            ColumnKind::Json
                .check(&Dynamic::map([("a", Dynamic::Int(1))]))
                .is_ok()
        );
    }
}
