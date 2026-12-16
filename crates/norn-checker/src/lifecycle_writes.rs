use norn_ir::{FactChangeOp, JsonValue};

pub mod codes {
    pub const UNKNOWN_TRANSITION: &str = "artifact_set.lifecycle.unknown_transition";
}

pub struct FactSchema<'a>(std::marker::PhantomData<&'a JsonValue>);

impl<'a> FactSchema<'a> {
    #[must_use]
    pub const fn of(_value: &'a JsonValue) -> Option<Self> {
        None
    }

    #[must_use]
    pub const fn ops(&self) -> Vec<FactChangeOp> {
        Vec::new()
    }

    #[must_use]
    pub const fn values(&self, _field: &str) -> Option<Vec<&'a str>> {
        None
    }
}
