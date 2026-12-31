use std::cell::RefCell;
use std::collections::BTreeSet;

use norn_ir::RuntimeValue;

use crate::cell_host::{FactState, FactVersion, JsonObject};

#[derive(Debug, Clone, Default)]
pub(super) struct Decided {
    pub(super) every: bool,
    pub(super) stored: BTreeSet<String>,
    pub(super) settled: BTreeSet<String>,
}

pub(super) struct Stored {
    pub(super) version: FactVersion,
    values: Option<JsonObject>,
    decided: RefCell<Decided>,
}

impl From<FactState> for Stored {
    fn from(state: FactState) -> Self {
        Self {
            version: state.version,
            values: state.values,
            decided: RefCell::default(),
        }
    }
}

impl Stored {
    pub(super) const fn exists(&self) -> bool {
        self.values.is_some()
    }

    pub(super) fn decides(&self, property: &str) -> Option<&RuntimeValue> {
        let mut decided = self.decided.borrow_mut();
        decided.stored.insert(property.to_owned());
        self.values.as_ref()?.get(property)
    }

    pub(super) fn settles(&self, property: &str) {
        let mut decided = self.decided.borrow_mut();
        decided.settled.insert(property.to_owned());
    }

    pub(super) fn judged(&self, by: Option<BTreeSet<String>>) -> Option<&JsonObject> {
        let mut decided = self.decided.borrow_mut();
        if let Some(named) = by {
            decided.settled.extend(named.iter().cloned());
            decided.stored.extend(named);
        } else {
            decided.every = true;
        }
        self.values.as_ref()
    }

    pub(super) const fn carried(&self) -> Option<&JsonObject> {
        self.values.as_ref()
    }

    pub(super) fn decided(&self) -> Decided {
        self.decided.borrow().clone()
    }
}
