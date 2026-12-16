#![doc = " Closed domain enums replacing flat `Option<T>` flags on [`CommitBatch`] and [`ReceiptBody`]."]

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::QuantityBatch;

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a reference predicate"
)]
pub(crate) const fn is_zero(value: &u64) -> bool {
    *value == 0
}

macro_rules! opt_enum {
    ($name:ident, $none:ident, $some:ident, $ty:ty) => {
        #[derive(Debug, Clone, Default, PartialEq, Eq)]
        pub enum $name { #[default] $none, $some($ty) }
        impl $name {
            #[must_use] pub fn from_option(v: Option<$ty>) -> Self { v.map_or(Self::$none, Self::$some) }
            #[must_use] pub const fn is_none(&self) -> bool { matches!(self, Self::$none) }
            #[must_use] pub const fn is_some(&self) -> bool { matches!(self, Self::$some(_)) }
            #[must_use] pub const fn as_ref(&self) -> Option<&$ty> { match self { Self::$none => None, Self::$some(v) => Some(v) } }
        }
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> { self.as_ref().serialize(s) }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> { Ok(Self::from_option(Option::<$ty>::deserialize(d)?)) }
        }
        impl PartialEq<Option<$ty>> for $name { fn eq(&self, other: &Option<$ty>) -> bool { self.as_ref() == other.as_ref() } }
        impl PartialEq<$name> for Option<$ty> { fn eq(&self, other: &$name) -> bool { self.as_ref() == other.as_ref() } }
    };
    (copy $name:ident, $none:ident, $some:ident, $ty:ty) => {
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
        pub enum $name { #[default] $none, $some($ty) }
        impl $name {
            #[must_use] pub const fn from_option(v: Option<$ty>) -> Self { match v { Some(x) => Self::$some(x), None => Self::$none } }
            #[must_use] pub const fn is_none(self) -> bool { matches!(self, Self::$none) }
            #[allow(clippy::trivially_copy_pass_by_ref, reason = "serde skip_serializing_if requires &self")]
            pub(crate) const fn is_none_ref(&self) -> bool { matches!(self, Self::$none) }
            #[must_use] pub const fn is_some(self) -> bool { matches!(self, Self::$some(_)) }
            #[must_use] pub const fn as_option(self) -> Option<$ty> { match self { Self::$none => None, Self::$some(v) => Some(v) } }
            #[must_use] pub const fn unwrap_or(self, default: $ty) -> $ty { match self { Self::$none => default, Self::$some(v) => v } }
            #[must_use] pub fn is_some_and(self, p: impl FnOnce($ty) -> bool) -> bool { matches!(self, Self::$some(v) if p(v)) }
        }
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> { self.as_option().serialize(s) }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> { Ok(Self::from_option(Option::<$ty>::deserialize(d)?)) }
        }
        impl PartialEq<Option<$ty>> for $name { fn eq(&self, other: &Option<$ty>) -> bool { self.as_option() == *other } }
        impl PartialEq<$name> for Option<$ty> { fn eq(&self, other: &$name) -> bool { *self == other.as_option() } }
    };
}

opt_enum!(QuantityIntentPin, None, Pinned, String);
impl QuantityIntentPin {
    #[must_use]
    pub fn as_deref(&self) -> Option<&str> {
        self.as_ref().map(String::as_str)
    }
}

opt_enum!(
    ReceiptQuantityRequests,
    None,
    Recorded,
    QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>
);
opt_enum!(
    ReceiptQuantityResults,
    None,
    Recorded,
    QuantityBatch<norn_kernel::quantity::QuantityResult>
);
impl ReceiptQuantityResults {
    #[must_use]
    pub fn to_option(&self) -> Option<QuantityBatch<norn_kernel::quantity::QuantityResult>> {
        self.as_ref().cloned()
    }
}

opt_enum!(copy AtomicBackfillSpan, None, Through, u64);
