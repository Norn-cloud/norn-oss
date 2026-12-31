use norn_cell::{PayloadLimit, StoreOptions};
use serde_json::{Value, json};

use super::super::{ACTION, RULES, TREASURY, VAULT, altered, asked_with, faulty, part, put};
use super::{
    AUDIT, Choice, Failure, HOLDER, Later, Path, SEAL, Told, VAULT_TYPE, asked, call, changed,
    code, definitions, put_row, saved, settled, state, truth, vaults,
};

const ENOUGH: usize = 1 << 20;
const AMOUNT: i64 = 3;
const LABEL: usize = 4_096;
const TOO_LARGE: &str = "action.write.too_large";
const LIMIT: &str = "one save holds at most";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kept {
    Nothing,
    Refusal,
    Success,
}

struct Probe {
    folder: tempfile::TempDir,
    plain: Vec<u8>,
    sealed: Vec<u8>,
    withheld: Value,
    unconfirmed: Value,
    closed: Value,
}

fn whole(told: &Told) -> Value {
    json!([told.status, settled(told.body.clone())])
}

fn labelling() -> Result<Vec<Value>, Failure> {
    let mut documents = definitions()?;
    let vault = part(&mut documents, VAULT)?;
    let field = format!("{RULES}/object/properties/label");
    let text = json!({"kind": "text", "maxBytes": LABEL});
    put(vault, &field, "type", text.clone())?;
    for place in ["/payload/objectType/properties/0", &field] {
        put(vault, place, "markings", json!([TREASURY]))?;
    }
    let label = json!({
        "binding": "vault", "objectType": VAULT_TYPE, "property": "label",
        "rule": {
            "ruleId": "treasury.disburse.write.vault.label", "ruleVersion": "3",
            "params": {}, "output": text,
            "slice": [{"key": "triggerObject", "name": "vault", "objectType": VAULT_TYPE}],
            "program": {"params": [], "body": {"result": 0, "lets": [{
                "id": 0, "ty": text,
                "op": {"kind": "const", "value": {"kind": "text", "value": "l".repeat(LABEL)}}
            }]}}
        }
    });
    part(&mut documents, "treasury.disburse.action")?
        .pointer_mut(&format!("{RULES}/action/writes"))
        .and_then(Value::as_array_mut)
        .ok_or("no writes")?
        .push(label);
    Ok(documents)
}

fn says_nothing_of_the_limit(told: &Told, label: &str) {
    let words = told.body.to_string();
    assert!(
        !words.contains(TOO_LARGE) && !words.contains(LIMIT),
        "{label}: {words}"
    );
}

impl Probe {
    fn new() -> Result<Self, Failure> {
        let folder = tempfile::tempdir()?;
        let first = folder.path().join("first.sqlite");
        vaults(&first, &labelling()?)?;
        let seal = put_row(SEAL, "s1", [("note", "sealed".into())]);
        saved(&first, false, vec![seal])?;
        let plain = copied(&first)?;
        changed(&first, Later::Used, &[])?;
        let sealed = copied(&first)?;
        let mut probe = Self {
            folder,
            plain,
            sealed,
            withheld: Value::Null,
            unconfirmed: Value::Null,
            closed: Value::Null,
        };

        let stored = probe.fresh("sealed", &probe.sealed)?;
        let told = asked(&stored, HOLDER, "", &call("once", AMOUNT, Choice::Open))?;
        assert!(told.status >= 400, "{}", told.body);
        assert!(!told.body.to_string().contains(AUDIT), "{}", told.body);
        probe.withheld = whole(&told);

        let stored = probe.fresh("faulty", &probe.plain)?;
        altered(&stored, &faulty())?;
        let told = asked(&stored, HOLDER, "", &call("once", AMOUNT, Choice::Closed))?;
        assert_eq!(code(&told), "action.save_unconfirmed", "{}", told.body);
        probe.unconfirmed = whole(&told);

        let stored = probe.fresh("unique", &probe.plain)?;
        altered(
            &stored,
            "CREATE UNIQUE INDEX one_balance ON \"o:treasury.Vault\" (\"p:balance\");",
        )?;
        let body = call("once", AMOUNT, Choice::Closed);
        let told = asked(&stored, HOLDER, "", &body)?;
        assert_eq!(told.status, 200, "{}", told.body);
        probe.closed = whole(&told);
        assert_eq!(whole(&asked(&stored, HOLDER, "", &body)?), probe.closed);
        let result = asked(&stored, HOLDER, "", &call("once", AMOUNT, Choice::Open))?;
        assert_eq!(code(&result), "commit.refused", "{}", result.body);
        Ok(probe)
    }

    fn fresh(&self, name: &str, bytes: &[u8]) -> Result<std::path::PathBuf, Failure> {
        let stored = self.folder.path().join(format!("{name}.sqlite"));
        for suffix in ["-wal", "-shm"] {
            let beside = self.folder.path().join(format!("{name}.sqlite{suffix}"));
            if beside.exists() {
                std::fs::remove_file(beside)?;
            }
        }
        std::fs::write(&stored, bytes)?;
        Ok(stored)
    }

    fn closed_call(&self, role: &str, bytes: usize) -> Result<Kept, Failure> {
        let label = format!("{role} {bytes}");
        let stored = self.fresh("closed", &self.plain)?;
        let before = state(&stored)?;
        let body = call("once", AMOUNT, Choice::Closed);
        let ask = || asked_with(&stored, limited(bytes), role, "", &body);
        let told = ask()?;
        says_nothing_of_the_limit(&told, &label);
        let after = state(&stored)?;
        let kept = after != before;
        let wanted = if kept {
            &self.closed
        } else {
            &self.unconfirmed
        };
        assert_eq!(&whole(&told), wanted, "{label}");
        assert_eq!(&whole(&ask()?), wanted, "{label}");
        assert_eq!(state(&stored)?, after, "{label}");
        if role != HOLDER {
            return Ok(if kept { Kept::Refusal } else { Kept::Nothing });
        }
        let result = asked(&stored, HOLDER, "", &call("once", AMOUNT, Choice::Open))?;
        if kept && code(&result) == "commit.refused" {
            return Ok(Kept::Refusal);
        }
        truth(&result, true, &label);
        Ok(if kept { Kept::Success } else { Kept::Nothing })
    }

    fn opened_call(&self, kept: Kept, bytes: usize) -> Result<(), Failure> {
        let body = call("once", AMOUNT, Choice::Open);
        let stored = self.fresh("sealed", &self.sealed)?;
        let before = state(&stored)?;
        let told = asked_with(&stored, limited(bytes), HOLDER, "", &body)?;
        assert_eq!(whole(&told), self.withheld, "{bytes}");
        assert_eq!(state(&stored)?, before, "{bytes}");

        let stored = self.fresh("opened", &self.plain)?;
        let told = asked_with(&stored, limited(bytes), HOLDER, "", &body)?;
        match kept {
            Kept::Success => truth(&told, true, &bytes.to_string()),
            Kept::Nothing | Kept::Refusal => {
                assert_eq!((told.status, code(&told)), (422, TOO_LARGE), "{bytes}");
            }
        }
        Ok(())
    }

    fn at(&self, bytes: usize) -> Result<Kept, Failure> {
        self.closed_call(HOLDER, bytes)
    }

    fn first_at_least(&self, wanted: Kept) -> Result<usize, Failure> {
        let (mut low, mut high) = (0_usize, ENOUGH);
        while high.saturating_sub(low) > 1 {
            let middle = low.midpoint(high);
            if self.at(middle)? >= wanted {
                high = middle;
            } else {
                low = middle;
            }
        }
        Ok(high)
    }
}

fn copied(stored: &Path) -> Result<Vec<u8>, Failure> {
    let runtime = super::opened(stored, &[])?;
    let _ = runtime
        .checkpoint_wal_truncate()
        .map_err(|error| error.explanation)?;
    drop(runtime);
    Ok(std::fs::read(stored)?)
}

fn limited(bytes: usize) -> StoreOptions {
    StoreOptions {
        payload_limit: PayloadLimit::at_most(bytes),
        ..StoreOptions::default()
    }
}

#[test]
fn a_result_too_large_to_save_is_told_only_to_whoever_may_open_it() {
    norn_testkit::finite::check_property([1_usize, 700], |distance| {
        let checked = answers(distance).map_err(|error| error.to_string());
        assert_eq!(checked, Ok(()), "{ACTION} {distance}");
    });
}

fn answers(distance: usize) -> Result<(), Failure> {
    let probe = Probe::new()?;
    let refusal = probe.first_at_least(Kept::Refusal)?;
    let success = probe.first_at_least(Kept::Success)?;
    assert!(refusal < success && success < ENOUGH, "{refusal} {success}");
    for (bytes, wanted) in [
        (refusal.saturating_sub(distance).max(1), Kept::Nothing),
        (refusal.saturating_sub(1), Kept::Nothing),
        (refusal, Kept::Refusal),
        (success.saturating_sub(1), Kept::Refusal),
        (success, Kept::Success),
        (success.saturating_add(distance), Kept::Success),
    ] {
        assert_eq!(probe.at(bytes)?, wanted, "{bytes}");
        let _other = probe.closed_call("operator", bytes)?;
        probe.opened_call(wanted, bytes)?;
    }
    Ok(())
}
