//! Reflection: every column value can show itself as a [`Dynamic`] (ADR-0014), so tables can be
//! read generically (Python, property editors), and simple values can be set back from one.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use crate::handle::{Handle, RowRef};
use crate::order::OrderKey;
use crate::schema::Table;

/// A value as bindings and generic tools see it.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Dynamic {
    #[default]
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    List(Vec<Dynamic>),
    /// Named fields, in order.
    Map(Vec<(String, Dynamic)>),
    /// A row of the named table, as a packed id (index in the high half, generation in the low).
    Handle {
        table: &'static str,
        id: u64,
    },
    /// A summary of bulk data (accessor values, image bytes, polygon forms), which is read whole
    /// through dedicated readers instead.
    Data {
        kind: &'static str,
        summary: Vec<(String, Dynamic)>,
    },
}

impl Dynamic {
    pub fn map(fields: impl IntoIterator<Item = (impl Into<String>, Dynamic)>) -> Self {
        Self::Map(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    /// A field of a map, if this is one and has it.
    pub fn get(&self, key: &str) -> Option<&Dynamic> {
        match self {
            Self::Map(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn type_name(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Bool(_) => "a bool",
            Self::Int(_) => "an integer",
            Self::Float(_) => "a number",
            Self::String(_) => "a string",
            Self::List(_) => "a list",
            Self::Map(_) => "a map",
            Self::Handle { .. } => "a handle",
            Self::Data { .. } => "data",
        }
    }
}

/// Why a [`Dynamic`] couldn't become a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReflectError {
    /// This type can't be set from a dynamic value (bulk or derived data).
    ReadOnly(&'static str),
    /// Expected one kind of value, got another.
    Expected {
        expected: String,
        found: &'static str,
    },
    /// The value is of the right kind but out of range or unknown (an enum variant, say).
    Invalid(String),
}

impl ReflectError {
    pub fn expected(expected: impl Into<String>, found: &Dynamic) -> Self {
        Self::Expected {
            expected: expected.into(),
            found: found.type_name(),
        }
    }
}

impl fmt::Display for ReflectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadOnly(what) => write!(f, "{what} can't be set directly"),
            Self::Expected { expected, found } => write!(f, "expected {expected}, got {found}"),
            Self::Invalid(reason) => write!(f, "{reason}"),
        }
    }
}

impl std::error::Error for ReflectError {}

/// A value that shows itself as a [`Dynamic`], and maybe can be made from one. Every column value
/// implements it (the store's `Value` requires it).
pub trait Reflect {
    fn reflect(&self) -> Dynamic;

    /// The value a dynamic one stands for. Types that can't be set directly (bulk data, values
    /// that commands derive) keep the default, which refuses.
    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError>
    where
        Self: Sized,
    {
        let _ = value;
        Err(ReflectError::ReadOnly(std::any::type_name::<Self>()))
    }

    /// The names an enum without fields reflects as, for frontends to choose from.
    fn choices() -> Option<&'static [&'static str]>
    where
        Self: Sized,
    {
        None
    }

    /// How fields within a structured value are shown, by path (`transform.rotation`).
    fn hints() -> Vec<(&'static str, crate::Hint)>
    where
        Self: Sized,
    {
        Vec::new()
    }
}

/// Run-time tables' cells hold dynamic values as they are.
impl Reflect for Dynamic {
    fn reflect(&self) -> Dynamic {
        self.clone()
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        Ok(value.clone())
    }
}

impl Reflect for bool {
    fn reflect(&self) -> Dynamic {
        Dynamic::Bool(*self)
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        match value {
            Dynamic::Bool(b) => Ok(*b),
            other => Err(ReflectError::expected("a bool", other)),
        }
    }
}

macro_rules! integers {
    ($($t:ty),*) => {$(
        impl Reflect for $t {
            fn reflect(&self) -> Dynamic {
                Dynamic::Int(*self as i64)
            }

            fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
                match value {
                    Dynamic::Int(i) => <$t>::try_from(*i).map_err(|_| {
                        ReflectError::Invalid(format!("{i} is out of range for {}", stringify!($t)))
                    }),
                    other => Err(ReflectError::expected("an integer", other)),
                }
            }
        }
    )*};
}
// Not u8, so byte buffers can reflect as data instead of lists (see `Vec<u8>` below).
integers!(u16, u32, i32, i64);

impl Reflect for u64 {
    /// Reflects as an integer, wrapping above `i64::MAX` (packed ids fit).
    fn reflect(&self) -> Dynamic {
        Dynamic::Int(*self as i64)
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        match value {
            Dynamic::Int(i) => Ok(*i as u64),
            other => Err(ReflectError::expected("an integer", other)),
        }
    }
}

macro_rules! floats {
    ($($t:ty),*) => {$(
        impl Reflect for $t {
            fn reflect(&self) -> Dynamic {
                Dynamic::Float(f64::from(*self))
            }

            fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
                match value {
                    Dynamic::Float(f) => Ok(*f as $t),
                    Dynamic::Int(i) => Ok(*i as $t),
                    other => Err(ReflectError::expected("a number", other)),
                }
            }
        }
    )*};
}
floats!(f32, f64);

impl Reflect for String {
    fn reflect(&self) -> Dynamic {
        Dynamic::String(self.clone())
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        match value {
            Dynamic::String(s) => Ok(s.clone()),
            other => Err(ReflectError::expected("a string", other)),
        }
    }
}

impl Reflect for &'static str {
    fn reflect(&self) -> Dynamic {
        Dynamic::String((*self).to_owned())
    }
}

impl<T: Reflect> Reflect for Option<T> {
    fn reflect(&self) -> Dynamic {
        self.as_ref().map_or(Dynamic::None, Reflect::reflect)
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        match value {
            Dynamic::None => Ok(None),
            other => T::from_dynamic(other).map(Some),
        }
    }

    fn choices() -> Option<&'static [&'static str]> {
        T::choices()
    }

    fn hints() -> Vec<(&'static str, crate::Hint)> {
        T::hints()
    }
}

impl<T: Reflect> Reflect for Vec<T> {
    fn reflect(&self) -> Dynamic {
        Dynamic::List(self.iter().map(Reflect::reflect).collect())
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        match value {
            Dynamic::List(items) => items.iter().map(T::from_dynamic).collect(),
            other => Err(ReflectError::expected("a list", other)),
        }
    }
}

impl<T: Reflect, const N: usize> Reflect for [T; N] {
    fn reflect(&self) -> Dynamic {
        Dynamic::List(self.iter().map(Reflect::reflect).collect())
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        let items: Vec<T> = Vec::from_dynamic(value)?;
        let count = items.len();
        items
            .try_into()
            .map_err(|_| ReflectError::Invalid(format!("expected {N} values, got {count}")))
    }
}

impl<A: Reflect, B: Reflect> Reflect for (A, B) {
    fn reflect(&self) -> Dynamic {
        Dynamic::List(vec![self.0.reflect(), self.1.reflect()])
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        match value {
            Dynamic::List(items) if items.len() == 2 => {
                Ok((A::from_dynamic(&items[0])?, B::from_dynamic(&items[1])?))
            }
            other => Err(ReflectError::expected("a pair", other)),
        }
    }
}

impl<T: Reflect> Reflect for Arc<T> {
    fn reflect(&self) -> Dynamic {
        (**self).reflect()
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        T::from_dynamic(value).map(Arc::new)
    }
}

impl<T: Table> Reflect for Handle<T> {
    fn reflect(&self) -> Dynamic {
        Dynamic::Handle {
            table: T::TABLE_NAME,
            id: self.to_bits(),
        }
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        match value {
            Dynamic::Handle { table, id } if *table == T::TABLE_NAME => Ok(Self::from_bits(*id)),
            other => Err(ReflectError::expected(
                format!("a handle to {}", T::TABLE_NAME),
                other,
            )),
        }
    }
}

impl Reflect for RowRef {
    fn reflect(&self) -> Dynamic {
        Dynamic::Int(((u64::from(self.index) << 32) | u64::from(self.generation)) as i64)
    }
}

/// Order keys are internal positions in a list; they show as their bytes, read-only.
impl Reflect for OrderKey {
    fn reflect(&self) -> Dynamic {
        Dynamic::List(
            self.as_bytes()
                .iter()
                .map(|&b| Dynamic::Int(i64::from(b)))
                .collect(),
        )
    }
}

/// JSON (glTF extras and extensions) maps one to one.
impl Reflect for serde_json::Value {
    fn reflect(&self) -> Dynamic {
        use serde_json::Value as J;
        match self {
            J::Null => Dynamic::None,
            J::Bool(b) => Dynamic::Bool(*b),
            J::Number(n) => n
                .as_i64()
                .map(Dynamic::Int)
                .unwrap_or_else(|| Dynamic::Float(n.as_f64().unwrap_or(f64::NAN))),
            J::String(s) => Dynamic::String(s.clone()),
            J::Array(items) => Dynamic::List(items.iter().map(Reflect::reflect).collect()),
            J::Object(map) => map.reflect(),
        }
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        use serde_json::Value as J;
        Ok(match value {
            Dynamic::None => J::Null,
            Dynamic::Bool(b) => J::Bool(*b),
            Dynamic::Int(i) => J::from(*i),
            Dynamic::Float(f) => serde_json::Number::from_f64(*f)
                .map(J::Number)
                .ok_or_else(|| ReflectError::Invalid(format!("{f} isn't a JSON number")))?,
            Dynamic::String(s) => J::String(s.clone()),
            Dynamic::List(items) => J::Array(
                items
                    .iter()
                    .map(J::from_dynamic)
                    .collect::<Result<_, _>>()?,
            ),
            Dynamic::Map(_) => J::Object(serde_json::Map::from_dynamic(value)?),
            other => return Err(ReflectError::expected("JSON", other)),
        })
    }
}

impl Reflect for serde_json::Map<String, serde_json::Value> {
    fn reflect(&self) -> Dynamic {
        Dynamic::Map(self.iter().map(|(k, v)| (k.clone(), v.reflect())).collect())
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        match value {
            Dynamic::Map(fields) => fields
                .iter()
                .map(|(k, v)| Ok((k.clone(), serde_json::Value::from_dynamic(v)?)))
                .collect(),
            other => Err(ReflectError::expected("a map", other)),
        }
    }
}

/// Bytes (image data) are bulk data: a summary, not a list of numbers.
impl Reflect for Vec<u8> {
    fn reflect(&self) -> Dynamic {
        Dynamic::Data {
            kind: "bytes",
            summary: vec![("len".into(), Dynamic::Int(self.len() as i64))],
        }
    }
}

/// Implements [`Reflect`] for an enum without fields: each variant reflects as its name.
#[macro_export]
macro_rules! reflect_unit_enum {
    ($type:ty { $($variant:ident),* $(,)? }) => {
        impl $crate::Reflect for $type {
            fn reflect(&self) -> $crate::Dynamic {
                $crate::Dynamic::String(match self { $(Self::$variant => stringify!($variant),)* }.to_owned())
            }

            fn from_dynamic(value: &$crate::Dynamic) -> Result<Self, $crate::ReflectError> {
                match value {
                    $crate::Dynamic::String(name) => match name.as_str() {
                        $(stringify!($variant) => Ok(Self::$variant),)*
                        other => Err($crate::ReflectError::Invalid(format!(
                            "{} has no variant {other}", stringify!($type)
                        ))),
                    },
                    other => Err($crate::ReflectError::expected("a variant name", other)),
                }
            }

            fn choices() -> Option<&'static [&'static str]> {
                Some(&[$(stringify!($variant)),*])
            }
        }
    };
}

impl<V: Reflect> Reflect for BTreeMap<String, V> {
    fn reflect(&self) -> Dynamic {
        Dynamic::Map(self.iter().map(|(k, v)| (k.clone(), v.reflect())).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_values_reflect_and_come_back() {
        fn round_trip<T: Reflect + PartialEq + std::fmt::Debug>(value: T) {
            assert_eq!(T::from_dynamic(&value.reflect()).unwrap(), value);
        }
        round_trip(true);
        round_trip(42u32);
        round_trip(-7i32);
        round_trip(1.5f32);
        round_trip(String::from("Duck"));
        round_trip(Some([1.0f32, 2.0, 3.0]));
        round_trip(None::<String>);
        round_trip(vec![(String::from("a"), 1u32)]);
        round_trip(Arc::new(
            serde_json::json!({ "a": [1, 2.5, null, "x"], "b": true }),
        ));
    }

    #[test]
    fn wrong_values_are_refused() {
        assert_eq!(
            u16::from_dynamic(&Dynamic::Int(70000)),
            Err(ReflectError::Invalid(
                "70000 is out of range for u16".into()
            ))
        );
        assert!(matches!(
            String::from_dynamic(&Dynamic::Int(1)),
            Err(ReflectError::Expected { .. })
        ));
        assert!(<[f32; 3]>::from_dynamic(&vec![1.0f32].reflect()).is_err());
        assert!(matches!(
            <&'static str>::from_dynamic(&Dynamic::String("x".into())),
            Err(ReflectError::ReadOnly(_))
        ));
    }
}
