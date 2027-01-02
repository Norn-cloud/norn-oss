use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use hegel::TestCase;
use hegel::generators as gs;
use norn_cell::engine::NativeEngine;
use norn_cell::{CellError, HostStore, Model, StoreOptions};
use norn_ir::RuntimeObject;

use crate::action_cell::admitted_store_on;
use crate::authz::{AccessRequest, Authorizer};
use crate::host::DevHost;
use crate::policy::PolicyEngine;
use crate::privacy::read_binding::retained_authority_matches;
use crate::refusal::Refusal;
use crate::scope::demo_scope;

type Outcome<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
type Identity = Option<(u64, String)>;

#[derive(Clone, Copy, Debug)]
enum Claim {
    None,
    Installed,
    StaleVersion,
    StaleReceipt,
}

impl Claim {
    fn resolve(self, installed: Option<&(u64, String)>) -> Identity {
        match self {
            Self::None => None,
            Self::Installed => installed.cloned(),
            Self::StaleVersion => Some(match installed {
                Some((version, receipt)) => (version.saturating_add(1), receipt.clone()),
                None => (1, "stale-receipt".to_owned()),
            }),
            Self::StaleReceipt => Some(match installed {
                Some((version, _receipt)) => (*version, "stale-receipt".to_owned()),
                None => (1, "stale-receipt".to_owned()),
            }),
        }
    }
}

struct DynamicAuthority {
    required: bool,
    identity: Arc<Mutex<Identity>>,
}

impl Authorizer for DynamicAuthority {
    fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
        Ok(())
    }

    fn authority_identity(&self) -> Identity {
        self.identity
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn requires_authority_identity(&self) -> bool {
        self.required
    }
}

fn open_store(
    folder: &Path,
    with_definitions: bool,
) -> Outcome<(HostStore<NativeEngine>, Identity)> {
    let path = folder.join("cell.db");
    let store = if with_definitions {
        let engine = NativeEngine::open(&path, StoreOptions::default())?;
        admitted_store_on(engine, &[], |model| Ok::<_, CellError>(model.clone()))
    } else {
        let model = Model::from_definitions(&[], &[])?;
        HostStore::open(&path, model, StoreOptions::default())?
    };
    let identity = store.read().active_definitions_identity()?;
    Ok((store, identity))
}

fn matches_oracle(
    required: bool,
    installed: Option<&(u64, String)>,
    claim: Option<&(u64, String)>,
) -> bool {
    match installed {
        Some((version, receipt)) => retained_authority_matches(
            *version,
            receipt,
            required,
            None,
            claim.map(|(active, hash)| (*active, hash.as_str())),
        ),
        None => claim.is_none(),
    }
}

fn check_pool_authority(
    folder: &Path,
    with_definitions: bool,
    required: bool,
    (initial_claim, lease_claim, reuse_claim): (Claim, Claim, Claim),
) -> Outcome<()> {
    let (store, installed) = open_store(folder, with_definitions)?;
    let initial = initial_claim.resolve(installed.as_ref());
    let at_lease = lease_claim.resolve(installed.as_ref());
    let at_reuse = reuse_claim.resolve(installed.as_ref());
    let slot = Arc::new(Mutex::new(initial.clone()));
    let authorizer = DynamicAuthority {
        required,
        identity: Arc::clone(&slot),
    };
    let host = DevHost::from_store(store, demo_scope(), |_| RuntimeObject::new())
        .map_err(|refusal| refusal.explanation)?
        .with_authorizer(authorizer);
    if host.readers.is_none() {
        return Err("file-backed store must open a read pool".into());
    }
    let reads = host.reads();
    slot.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone_from(&at_lease);
    let first = reads.with_store(|_store| Ok(()));
    let expected_first = matches_oracle(required, installed.as_ref(), initial.as_ref())
        && matches_oracle(required, installed.as_ref(), at_lease.as_ref());
    match first {
        Ok(()) if expected_first => {}
        Err(refusal) if !expected_first && refusal.code == "object.snapshot_moved" => return Ok(()),
        other => {
            return Err(format!(
                "first lease mismatch (defs={with_definitions}, required={required}, initial={initial_claim:?}, lease={lease_claim:?}): got {other:?}, expected ok={expected_first}"
            )
            .into());
        }
    }
    slot.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone_from(&at_reuse);
    let second = reads.with_store(|_store| Ok(()));
    let expected_second =
        initial == at_reuse && matches_oracle(required, installed.as_ref(), at_reuse.as_ref());
    match second {
        Ok(()) if expected_second => Ok(()),
        Err(refusal) if !expected_second && refusal.code == "object.snapshot_moved" => Ok(()),
        other => Err(format!(
            "reused lease mismatch (defs={with_definitions}, required={required}, initial={initial_claim:?}, reuse={reuse_claim:?}): got {other:?}, expected ok={expected_second}"
        )
        .into()),
    }
}

#[hegel::test(crate::hegel_cases(64))]
fn read_pool_lease_enforces_retained_authority_identity(tc: TestCase) {
    let with_definitions = tc.draw(gs::booleans());
    let required = tc.draw(gs::booleans());
    let claims = || {
        gs::sampled_from(vec![
            Claim::None,
            Claim::Installed,
            Claim::StaleVersion,
            Claim::StaleReceipt,
        ])
    };
    let initial = tc.draw(claims());
    let at_lease = tc.draw(claims());
    let at_reuse = tc.draw(claims());
    let checked = tempfile::tempdir().map_err(Into::into).and_then(|folder| {
        check_pool_authority(
            folder.path(),
            with_definitions,
            required,
            (initial, at_lease, at_reuse),
        )
    });
    assert!(checked.is_ok(), "{checked:?}");
}

#[hegel::test(crate::hegel_cases(16))]
fn unrefreshed_policy_engine_is_refused_until_refreshed_on_installed_cell(tc: TestCase) {
    let refresh_first = tc.draw(gs::booleans());
    let checked = tempfile::tempdir()
        .map_err(Into::into)
        .and_then(|folder| -> Outcome<()> {
            let (store, installed) = open_store(folder.path(), true)?;
            if installed.is_none() {
                return Err("provisioned store must carry definitions identity".into());
            }
            let policy = PolicyEngine::new();
            if refresh_first {
                policy
                    .refresh(&store)
                    .map_err(|refusal| refusal.explanation)?;
            }
            let host = DevHost::from_store(store, demo_scope(), |_| RuntimeObject::new())
                .map_err(|refusal| refusal.explanation)?
                .with_authorizer(policy.clone());
            let before = host.reads().with_store(|_store| Ok(()));
            if refresh_first {
                if before.is_err() {
                    return Err(format!("refreshed policy refused: {before:?}").into());
                }
            } else {
                match before {
                    Err(refusal) if refusal.code == "object.snapshot_moved" => {}
                    other => {
                        return Err(format!(
                            "unrefreshed policy should refuse with object.snapshot_moved, got {other:?}"
                        )
                        .into());
                    }
                }
                let cell = host.cell().map_err(|refusal| refusal.explanation)?;
                policy
                    .refresh(cell.owner())
                    .map_err(|refusal| refusal.explanation)?;
                drop(cell);
                host.reads()
                    .with_store(|_store| Ok(()))
                    .map_err(|refusal| refusal.explanation)?;
            }
            Ok(())
        });
    assert!(checked.is_ok(), "{checked:?}");
}
