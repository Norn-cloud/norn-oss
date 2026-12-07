//! Shared type environments for actions evaluated over one definition catalog.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use norn_expr::{ZenTypeEnv, schema};
use norn_ir::ActionRoot;

use crate::TypeCatalog;

const MAX_ACTIONS: usize = 32;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Environment {
    Command,
    Precondition,
    DeriveInput(usize),
    DeriveSlice(usize),
}

type ResolvedEnvironment = Result<Arc<ZenTypeEnv>, String>;

#[derive(Debug)]
struct ActionEntry {
    action: ActionRoot,
    environments: BTreeMap<Environment, ResolvedEnvironment>,
}

#[derive(Debug, Default)]
pub(crate) struct ActionWork(Mutex<Vec<ActionEntry>>);

impl ActionWork {
    fn environment(
        &self,
        action: &ActionRoot,
        kind: Environment,
        catalog_env: Option<&ZenTypeEnv>,
    ) -> ResolvedEnvironment {
        let mut actions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut entry =
            if let Some(position) = actions.iter().position(|entry| entry.action == *action) {
                actions.remove(position)
            } else {
                actions.truncate(MAX_ACTIONS - 1);
                ActionEntry {
                    action: action.clone(),
                    environments: BTreeMap::new(),
                }
            };
        let environment = entry
            .environments
            .entry(kind)
            .or_insert_with(|| {
                match kind {
                    Environment::Command | Environment::Precondition => {
                        schema::action_environment(action, catalog_env, action.derive.len())
                    }
                    Environment::DeriveInput(index) => {
                        schema::action_derivation_environment(action, index)
                    }
                    Environment::DeriveSlice(index) => {
                        schema::action_slice_derivation_environment(action, catalog_env, index)
                    }
                }
                .map(Arc::new)
            })
            .clone();
        actions.insert(0, entry);
        environment
    }
}

impl TypeCatalog<'_> {
    pub(super) fn action_environment(
        &self,
        action: &ActionRoot,
        kind: Environment,
        catalog_env: Option<&ZenTypeEnv>,
    ) -> ResolvedEnvironment {
        self.action_work().environment(action, kind, catalog_env)
    }

    pub(super) fn action_catalog_environment(
        &self,
        action: &ActionRoot,
    ) -> Result<Option<Arc<ZenTypeEnv>>, String> {
        action
            .slice
            .first()
            .map(|entry| &entry.object_type)
            .or_else(|| {
                action
                    .aggregates
                    .first()
                    .map(|aggregate| &aggregate.object_type)
            })
            .map(|object_type| self.shared_expression_environment(object_type))
            .transpose()
    }
}
