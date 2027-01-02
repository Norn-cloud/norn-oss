use std::fmt;

use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};

struct Tree(Option<Value>);

struct TreeVisitor;

impl<'de> Deserialize<'de> for Tree {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(TreeVisitor).map(Self)
    }
}

impl<'de> Visitor<'de> for TreeVisitor {
    type Value = Option<Value>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_unit<E: Error>(self) -> Result<Option<Value>, E> {
        Ok(Some(Value::Null))
    }

    fn visit_none<E: Error>(self) -> Result<Option<Value>, E> {
        Ok(Some(Value::Null))
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Option<Value>, D::Error> {
        deserializer.deserialize_any(self)
    }

    fn visit_bool<E: Error>(self, value: bool) -> Result<Option<Value>, E> {
        Ok(Some(Value::Bool(value)))
    }

    fn visit_i64<E: Error>(self, value: i64) -> Result<Option<Value>, E> {
        Ok(Some(Value::Number(value.into())))
    }

    fn visit_u64<E: Error>(self, value: u64) -> Result<Option<Value>, E> {
        Ok(Some(Value::Number(value.into())))
    }

    fn visit_f64<E: Error>(self, value: f64) -> Result<Option<Value>, E> {
        Ok(Number::from_f64(value).map(Value::Number))
    }

    fn visit_str<E: Error>(self, value: &str) -> Result<Option<Value>, E> {
        Ok(Some(Value::String(value.to_owned())))
    }

    fn visit_string<E: Error>(self, value: String) -> Result<Option<Value>, E> {
        Ok(Some(Value::String(value)))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut access: A) -> Result<Option<Value>, A::Error> {
        let mut values = Some(Vec::new());
        while let Some(Tree(value)) = access.next_element()? {
            values = values.zip(value).map(|(mut values, value)| {
                values.push(value);
                values
            });
        }
        Ok(values.map(Value::Array))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Option<Value>, A::Error> {
        let mut members = Some(Map::new());
        while let Some((name, Tree(value))) = access.next_entry::<String, _>()? {
            members = members.zip(value).and_then(|(mut members, value)| {
                let first = members.insert(name, value).is_none();
                first.then_some(members)
            });
        }
        Ok(members.map(Value::Object))
    }
}

pub(crate) fn decode<'de, D: Deserializer<'de>, T>(
    deserializer: D,
    name: &str,
    form: fn(Value) -> serde_json::Result<T>,
) -> Result<T, D::Error> {
    let Tree(value) = Tree::deserialize(deserializer)?;
    value
        .and_then(|value| form(value).ok())
        .ok_or_else(|| D::Error::custom(format_args!("{UNMATCHED} {name}")))
}

pub(crate) fn unmatched<T>(name: &str) -> serde_json::Result<T> {
    Err(Error::custom(format_args!("{UNMATCHED} {name}")))
}

const UNMATCHED: &str = "data did not match any variant of untagged enum";
