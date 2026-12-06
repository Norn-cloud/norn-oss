//! Binding property index specifications and bool-compatible wire codecs.

use std::fmt;

use serde::de::{self, MapAccess, Visitor};
use serde::ser::SerializeStruct as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Which index roles a binding requires on one stored property.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BindingIndexMode {
    /// Neither sort nor filter indexing requested.
    #[default]
    None,
    /// Only filter (ascending) index requested.
    FilterOnly,
    /// Only sort (ascending + descending) index requested.
    SortOnly,
    /// Both sort and filter indexing requested.
    SortAndFilter,
}

impl BindingIndexMode {
    /// Whether this mode requires sort indexes.
    #[must_use]
    pub const fn sorts(self) -> bool {
        matches!(self, Self::SortOnly | Self::SortAndFilter)
    }

    /// Whether this mode requires filter indexing.
    #[must_use]
    pub const fn filters(self) -> bool {
        matches!(self, Self::FilterOnly | Self::SortAndFilter)
    }

    /// Combine two index modes on the same `(object_type, property_id)` pair.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        match (
            self.sorts() || other.sorts(),
            self.filters() || other.filters(),
        ) {
            (true, true) => Self::SortAndFilter,
            (true, false) => Self::SortOnly,
            (false, true) => Self::FilterOnly,
            (false, false) => Self::None,
        }
    }
}

/// A direct property used by an admitted list binding's sort or filter.
///
/// The cell projects indexes for these properties into the owning object
/// table. Sort indexes require a root-owned property; filter indexes follow
/// the property declaration's physical table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingIndexSpec {
    /// Object type named by the binding.
    pub object_type: String,
    /// Direct, stored property id.
    pub property_id: String,
    /// Which index roles (sort, filter, or both) are projected for this property.
    pub mode: BindingIndexMode,
}

impl BindingIndexSpec {
    /// Construct a binding index specification for both sorting and filtering.
    #[must_use]
    pub fn sort_and_filter(object_type: impl Into<String>, property_id: impl Into<String>) -> Self {
        Self {
            object_type: object_type.into(),
            property_id: property_id.into(),
            mode: BindingIndexMode::SortAndFilter,
        }
    }

    /// Whether the binding sorts by this property.
    #[must_use]
    pub const fn sorts(&self) -> bool {
        self.mode.sorts()
    }

    /// Whether the binding filters by this property.
    #[must_use]
    pub const fn filters(&self) -> bool {
        self.mode.filters()
    }
}

impl Serialize for BindingIndexSpec {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("BindingIndexSpec", 4)?;
        state.serialize_field("objectType", &self.object_type)?;
        state.serialize_field("propertyId", &self.property_id)?;
        state.serialize_field("sort", &self.mode.sorts())?;
        state.serialize_field("filter", &self.mode.filters())?;
        state.end()
    }
}

impl<'de> Deserialize<'de> for BindingIndexSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        const FIELDS: &[&str] = &["objectType", "propertyId", "sort", "filter"];

        struct SpecVisitor;

        impl<'de> Visitor<'de> for SpecVisitor {
            type Value = BindingIndexSpec;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("struct BindingIndexSpec")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut object_type = None;
                let mut property_id = None;
                let mut sort = None;
                let mut filter = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "objectType" => {
                            if object_type.replace(map.next_value()?).is_some() {
                                return Err(de::Error::duplicate_field("objectType"));
                            }
                        }
                        "propertyId" => {
                            if property_id.replace(map.next_value()?).is_some() {
                                return Err(de::Error::duplicate_field("propertyId"));
                            }
                        }
                        "sort" => {
                            if sort.replace(map.next_value::<bool>()?).is_some() {
                                return Err(de::Error::duplicate_field("sort"));
                            }
                        }
                        "filter" => {
                            if filter.replace(map.next_value::<bool>()?).is_some() {
                                return Err(de::Error::duplicate_field("filter"));
                            }
                        }
                        other => return Err(de::Error::unknown_field(other, FIELDS)),
                    }
                }
                let object_type =
                    object_type.ok_or_else(|| de::Error::missing_field("objectType"))?;
                let property_id =
                    property_id.ok_or_else(|| de::Error::missing_field("propertyId"))?;
                let sort = sort.ok_or_else(|| de::Error::missing_field("sort"))?;
                let filter = filter.ok_or_else(|| de::Error::missing_field("filter"))?;
                let mode = match (sort, filter) {
                    (true, true) => BindingIndexMode::SortAndFilter,
                    (true, false) => BindingIndexMode::SortOnly,
                    (false, true) => BindingIndexMode::FilterOnly,
                    (false, false) => BindingIndexMode::None,
                };
                Ok(BindingIndexSpec {
                    object_type,
                    property_id,
                    mode,
                })
            }
        }

        deserializer.deserialize_struct("BindingIndexSpec", FIELDS, SpecVisitor)
    }
}
