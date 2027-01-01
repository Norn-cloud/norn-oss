use hegel::generators as gs;
use norn_api::runtime::DEFAULT_LOCAL_CLOCK_MS;
use norn_cell::engine_release::{self, EXPORTS, EngineVersion, RESULT_SOURCES_VERSION};
use norn_cell::{FactWriteRow, HostStore, MAIN_WORLD};
use norn_ir::RuntimeValue;
use norn_kernel::{FactExpectation, FactKey, FactVersion};
use serde_json::{Value, json};

use super::{
    AMOUNTS, AUDIT, BOTH, BTreeMap, CALL, Choice, Failure, HOLDER, Path, RULES, StoreOptions,
    TREASURY, Told, asked, call, code, demo_scope, kept, marked, opened, part, put, put_row,
    settled, state, truth, vaults, writes,
};
use crate::query_support::governed::commit_owned;

#[path = "outcome_limits.rs"]
mod limits;

const SEAL: &str = "treasury.Seal";
const VAULT_TYPE: &str = "treasury.Vault";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Later {
    Nothing,
    Used,
    Unused,
    Aside,
    StatedField,
    StatedBeside,
    CallRewritten,
}

const LATER: [Later; 7] = [
    Later::Nothing,
    Later::Used,
    Later::Unused,
    Later::Aside,
    Later::StatedField,
    Later::StatedBeside,
    Later::CallRewritten,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wanted {
    Opens,
    NeedsBoth,
    Stays,
}

impl Later {
    const fn wanted(self) -> Wanted {
        match self {
            Self::Nothing | Self::Aside => Wanted::Opens,
            Self::Used | Self::Unused | Self::StatedField | Self::StatedBeside => Wanted::NeedsBoth,
            Self::CallRewritten => Wanted::Stays,
        }
    }
}

const WITHOUT_SOURCES: EngineVersion = EngineVersion {
    reads_through: RESULT_SOURCES_VERSION.saturating_sub(1),
    ..EXPORTS
};

fn stated(
    documents: &mut [Value],
    artifact: &str,
    (at, field): (usize, &str),
) -> Result<(), Failure> {
    let document = part(documents, artifact)?;
    for place in [
        format!("/payload/objectType/properties/{at}"),
        format!("{RULES}/object/properties/{field}"),
    ] {
        put(document, &place, "markings", json!([AUDIT]))?;
    }
    Ok(())
}

fn definitions() -> Result<Vec<Value>, Failure> {
    let mut documents = marked()?;
    let mut seal = part(&mut documents, "treasury.Ledger.entity")?.clone();
    put(&mut seal, "", "artifactId", json!("treasury.Seal.entity"))?;
    put(&mut seal, "", "name", json!("Seal"))?;
    put(&mut seal, "/payload/objectType", "name", json!(SEAL))?;
    put(&mut seal, &format!("{RULES}/object"), "name", json!(SEAL))?;
    documents.push(seal);
    stated(&mut documents, "treasury.Seal.entity", (0, "note"))?;
    let rules = part(&mut documents, "treasury.policy.policy")?
        .pointer_mut("/payload/rules")
        .and_then(Value::as_array_mut)
        .ok_or("no rules")?;
    let mut read = rules
        .iter()
        .find(|rule| rule.get("ruleId") == Some(&json!("read_Ledger")))
        .cloned()
        .ok_or("no read rule")?;
    put(&mut read, "", "ruleId", json!("read_Seal"))?;
    put(&mut read, "", "resourceType", json!(SEAL))?;
    rules.push(read);
    Ok(documents)
}

fn saved(stored: &Path, from_seal: bool, rows: Vec<FactWriteRow>) -> Result<(), Failure> {
    let store = kept(stored)?;
    let mut batch = writes(
        demo_scope().key(),
        DEFAULT_LOCAL_CLOCK_MS.saturating_add(10),
        rows,
    );
    if from_seal {
        batch.marking_reads = vec![FactExpectation {
            key: FactKey::new(SEAL, "s1"),
            expected: FactVersion(store.read().version(MAIN_WORLD, SEAL, "s1")?),
        }];
    }
    drop(commit_owned(store, &batch)?);
    Ok(())
}

fn values(
    stored: &Path,
    object_type: &str,
    key: &str,
) -> Result<BTreeMap<String, RuntimeValue>, Failure> {
    let store = kept(stored)?;
    let row = store.read().object(MAIN_WORLD, object_type, key)?;
    Ok(row.ok_or_else(|| format!("no {key}"))?.values)
}

fn resaved(
    stored: &Path,
    from_seal: bool,
    (object_type, key): (&str, &str),
    change: Option<(&str, RuntimeValue)>,
) -> Result<(), Failure> {
    let mut held = values(stored, object_type, key)?;
    held.extend(change.map(|(field, value)| (field.to_owned(), value)));
    let row = FactWriteRow::Put {
        object_type: object_type.to_owned(),
        key: key.to_owned(),
        values: held,
    };
    saved(stored, from_seal, vec![row])
}

fn changed(stored: &Path, later: Later, keys: &[String]) -> Result<(), Failure> {
    let label = || Some(("label", RuntimeValue::from("later")));
    let vault = (VAULT_TYPE, "v1");
    match later {
        Later::Nothing => Ok(()),
        Later::Used => resaved(
            stored,
            true,
            vault,
            Some(("balance", RuntimeValue::from(450_i64))),
        ),
        Later::Unused => resaved(stored, true, vault, label()),
        Later::Aside => resaved(stored, true, (VAULT_TYPE, "v2"), label()),
        Later::StatedField | Later::StatedBeside => {
            let mut documents = definitions()?;
            if later == Later::StatedField {
                stated(&mut documents, "treasury.Vault.entity", (0, "label"))?;
            } else {
                stated(&mut documents, "treasury.Ledger.entity", (0, "note"))?;
            }
            drop(opened(stored, &documents)?);
            Ok(())
        }
        Later::CallRewritten => {
            for key in keys {
                let id = format!("treasury.disburse/{key}");
                resaved(stored, false, (CALL, &id), None)?;
            }
            Ok(())
        }
    }
}

fn knows_sources(stored: &Path) -> Result<bool, Failure> {
    let store = kept(stored)?;
    let mut known = false;
    for seq in 1..=store.export_commit_count()? {
        let record = store.export_record(seq)?.ok_or("a saved commit")?;
        let storage = record.storage_version.as_option();
        engine_release::admit_export(storage, EXPORTS)?;
        known |= engine_release::admit_export(storage, WITHOUT_SOURCES).is_err();
    }
    Ok(known)
}

fn unopened(told: Told, label: &str) -> Value {
    assert_eq!(told.status, 503, "{label}: {}", told.body);
    assert_eq!(code(&told), "action.outcome_unopened", "{label}");
    settled(told.body)
}

fn check(later: Later, restored: bool, first: Choice) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let source = directory.path().join("vault.sqlite");
    vaults(&source, &definitions()?)?;
    let seal = put_row(SEAL, "s1", [("note", "sealed".into())]);
    saved(&source, false, vec![seal])?;
    assert!(!knows_sources(&source)?);
    let key = |role: &str, amount: i64| format!("{role}-{amount}");
    let mut keys = Vec::new();
    for role in [HOLDER, BOTH] {
        for (amount, accepted) in AMOUNTS {
            let named = key(role, amount);
            let told = asked(&source, role, "", &call(&named, amount, first))?;
            if first == Choice::Open {
                truth(&told, accepted, &named);
            } else {
                assert_eq!(told.status, 200, "{named}: {}", told.body);
            }
            keys.push(named);
        }
    }
    assert!(knows_sources(&source)?);
    let stored = if restored {
        let target = directory.path().join("restored.sqlite");
        drop(HostStore::restore_proven_prefix_sync(
            &source,
            &target,
            &directory.path().join("export"),
            None,
            StoreOptions::default(),
            None,
        )?);
        assert!(knows_sources(&target)?);
        target
    } else {
        source
    };
    changed(&stored, later, &keys)?;
    let mut answers = Vec::new();
    for role in [HOLDER, BOTH] {
        let opens = match later.wanted() {
            Wanted::Opens => true,
            Wanted::NeedsBoth => role == BOTH,
            Wanted::Stays => false,
        };
        for (amount, accepted) in AMOUNTS {
            let named = key(role, amount);
            let before = state(&stored)?;
            let told = asked(&stored, role, "", &call(&named, amount, Choice::Open))?;
            if !opens {
                answers.push(unopened(told, &named));
                assert_eq!(state(&stored)?, before, "{named}");
                let closed = asked(&stored, role, "", &call(&named, amount, Choice::Closed))?;
                assert_eq!(closed.status, 200, "{named}: {}", closed.body);
                continue;
            }
            truth(&told, accepted, &named);
            let after = state(&stored)?.1;
            let Some([entry]) = after.get(before.1.len()..) else {
                return Err(format!("{named}: not one opening").into());
            };
            let wanted: &[&str] = if later.wanted() == Wanted::Opens {
                &[TREASURY]
            } else {
                &[AUDIT, TREASURY]
            };
            assert_eq!(entry.markings, wanted, "{named}");
        }
    }
    assert!(answers.iter().all(|told| Some(told) == answers.first()));
    Ok(())
}

#[hegel::test(crate::hegel_cases(28))]
fn a_result_opens_again_for_whoever_may_see_its_sources_now(tc: hegel::TestCase) {
    let later = tc.draw(gs::sampled_from(LATER.to_vec()));
    let restored = tc.draw(gs::booleans());
    let first = tc.draw(gs::sampled_from(vec![Choice::Closed, Choice::Open]));
    let checked = check(later, restored, first).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{later:?} {restored} {first:?}");
}
