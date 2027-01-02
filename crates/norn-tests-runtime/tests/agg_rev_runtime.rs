use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::path::Path;

use norn_authoring::{EnvelopeOptions, v2};
use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_cell::{
    InstalledDefinitionInput, Model, StoreOptions, function_command_record_type,
    kernel_record_types_recording_claim_deltas,
};
use norn_checker::{DiagnosticSeverity, EntityArtifactSetContext, check_artifact_set};
use norn_ir::{ActionRoot, ArtifactEnvelope, Decimal, RuntimeObject, RuntimeValue};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionDenial, ActionOutcome, ActionReadAuthzRequest,
    ActionReadTypeAuthzRequest, CellHost, FactKey, LogicalTime, Refusable, commit_action,
};
use norn_testkit::finite::check_property;
use serde_json::{Value, from_value, json};

use super::review_journey::{Cell, Installable, ResultOf, call};

fn installable(mut docs: Vec<Value>) -> ResultOf<Installable> {
    let mut objects = kernel_record_types_recording_claim_deltas();
    objects.push(function_command_record_type());
    for object in docs
        .iter()
        .filter_map(|doc| doc.pointer("/payload/objectType"))
    {
        objects.push(from_value(object.clone())?);
    }
    docs.push(json!({"irVersion":"0.1","artifactId":"core.Document.entity","kind":"entity","namespace":"core",
        "name":"Document","version":"1.0.0","lifecycle":"draft","scope":{},"dependencies":[],
        "provenance":{"source":"system"},"payload":{"entityVersion":"2.0","interface":{"name":"core.Document"}}}));
    let interfaces = docs
        .iter()
        .filter_map(|doc| doc.pointer("/payload/interface"))
        .cloned()
        .map(from_value)
        .collect::<Result<Vec<_>, _>>()?;
    let artifacts: Vec<ArtifactEnvelope> = from_value(json!(docs))?;
    let stated = StatedMarkings::of_artifacts(&artifacts)?;
    let snapshot = ModelDefinitionSnapshot {
        object_types: objects,
        property_types: Vec::new(),
        interfaces,
        binding_indexes: Vec::new(),
        law_artifacts: Vec::new(),
        setting_artifacts: Vec::new(),
        membership: None,
        derived_aggregates: Vec::new(),
        reversals: Vec::new(),
    };
    let model = Model::from_snapshot(&snapshot, &stated)?.with_governing_laws(&artifacts)?;
    let input = InstalledDefinitionInput {
        canonical_set: String::from_utf8(RuntimeValue::from_json(json!(docs))?.canonical_json()?)?,
        registry: vec![],
        receipt_sha256: "agg-rev-fixture".into(),
        admission_receipt: None,
        readmission: None,
        diff: json!({}),
        installed_at: 1,
        layout: None,
    };
    Ok((model, artifacts, input))
}

fn map_err<T, E: Debug>(res: Result<T, E>) -> Result<T, String> {
    res.map_err(|err| format!("{err:?}"))
}

fn dec(text: &str) -> Result<RuntimeValue, String> {
    Ok(RuntimeValue::Number(map_err(Decimal::parse(text))?))
}

fn some<T>(opt: Option<T>, label: &str) -> Result<T, String> {
    opt.ok_or_else(|| format!("missing {label}"))
}

struct OpenPolicy {
    policy: V2Policy,
    reveal: BTreeSet<String>,
}

impl ActionAuthorizer for OpenPolicy {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(&self.policy)
    }

    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }

    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }

    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }

    fn reveals_marking(&self, _: &str, id: &str) -> bool {
        self.reveal.contains(id)
    }
}

fn compile_and_check(source: &str) -> ResultOf<(Vec<Value>, Vec<ArtifactEnvelope>)> {
    let output = match v2::compile_source("/agg_rev.ts", source, &v2::Options::default())
        .map_err(|e| format!("{e:?}"))?
    {
        v2::Outcome::Ok(output) => output,
        v2::Outcome::Err { diagnostics } => {
            return Err(format!("fixture rejected: {diagnostics:?}").into());
        }
    };
    let docs = v2::envelopes(
        &output,
        &EnvelopeOptions {
            source_path: "agg_rev.ts".to_owned(),
            ..EnvelopeOptions::default()
        },
    )?;
    let (_, artifacts, _) = installable(docs.clone())?;
    let registry = BTreeSet::new();
    let ctx = EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    let errors: Vec<_> = check_artifact_set(&artifacts, &ctx)
        .into_iter()
        .filter(|d| d.severity == DiagnosticSeverity::Error)
        .collect();
    if !errors.is_empty() {
        return Err(format!("checker rejected fixture: {errors:?}").into());
    }
    Ok((docs, artifacts))
}

fn action_named(artifacts: &[ArtifactEnvelope], artifact_id: &str) -> ResultOf<ActionRoot> {
    let doc = artifacts
        .iter()
        .find(|d| d.artifact_id == artifact_id)
        .ok_or_else(|| format!("missing action {artifact_id}"))?;
    Ok(doc.payload.to_json_value().decode()?)
}

struct Harness {
    cell: Cell,
    model: Model,
    auth: OpenPolicy,
    artifacts: Vec<ArtifactEnvelope>,
}

impl Harness {
    fn open(source: &str, db: &Path) -> Result<Self, String> {
        let (docs, _) = map_err(compile_and_check(source))?;
        let (model, artifacts, install) = map_err(installable(docs))?;
        let policy = map_err(V2Policy::from_artifacts(&artifacts))?;
        let mut cell = map_err(Cell::open(
            db,
            model.clone(),
            StoreOptions::default(),
            "example/dev",
            |_| RuntimeObject::new(),
        ))?;
        map_err(cell.install_definitions(model.clone(), install, Some(0)))?;
        cell.advance_to(LogicalTime::from_millis(100));
        let auth = OpenPolicy {
            policy,
            reveal: BTreeSet::new(),
        };
        Ok(Self {
            cell,
            model,
            auth,
            artifacts,
        })
    }

    fn run_action(
        &mut self,
        artifact_id: &str,
        idem: &str,
        ids: &BTreeMap<String, String>,
        input: &Value,
    ) -> Result<Result<ActionOutcome, String>, String> {
        let act = map_err(action_named(&self.artifacts, artifact_id))?;
        let catalog = self
            .model
            .type_catalog()
            .with_governing_laws(self.model.law_artifacts());
        let mut request = call(&act, artifact_id, idem);
        request.actor = "clerk".into();
        request.input = map_err(from_value(json!({ "ids": ids, "input": input })))?;
        let result =
            map_err(self.cell.with_definitions_version(1, |c| {
                commit_action(c, &catalog, &request, &self.auth)
            }))?;
        Ok(result.map_err(|error| {
            let refusal = error.refusal();
            format!("{}: {}", refusal.code, refusal.message)
        }))
    }
}

const LEDGER_V1: &str = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({
  namespace: "vault",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "vault.ops",
})
export const Bucket = Norn.object(app, {
  name: "Bucket",
  implements: ["core.Document"],
  properties: {
    currency: T.enum(["USD", "EUR"]),
    active_count: T.derivedCount({
      from: "vault.Posting",
      via: "bucket",
      where: (row) => !row.reversed && !row.is_reversal && row.tag === "ok",
      hi: 10000,
    }),
    balance: T.derivedSum({
      from: "vault.Posting",
      via: "bucket",
      field: "amount",
      type: T.decimal({
        scale: 2,
        lo: "-100000.00",
        hi: "100000.00",
        currencySource: { links: [], property: "currency" },
        additivity: { kind: "additive" },
      }),
      negateWhen: (row) => row.is_reversal,
    }),
  },
})
export const Posting = Norn.object(app, {
  name: "Posting",
  implements: ["core.Document"],
  reversible: { order: "latest_first", parent: "bucket" },
  properties: {
    tag: T.text({ maxBytes: 32 }),
    amount: T.decimal({
      scale: 2,
      lo: "0.01",
      hi: "10000.00",
      currencySource: { links: ["bucket"], property: "currency" },
      additivity: { kind: "additive" },
    }),
  },
  links: {
    bucket: T.link(Bucket, "one"),
  },
})
export const open_bucket = Norn.action(app, {
  id: "open_bucket",
  produces: { bucket: Bucket },
  input: { currency: T.enum(["USD", "EUR"]) },
  decide: (ctx) => ({
    write: { bucket: { currency: ctx.input.currency } },
  }),
})
export const post = Norn.action(app, {
  id: "post",
  pins: { bucket: Bucket },
  produces: { posting: Posting },
  input: { amount: T.decimal({ scale: 2, lo: "0.01", hi: "10000.00" }) },
  decide: (ctx) => ({
    write: { posting: { tag: "ok", amount: ctx.input.amount, bucket: ctx.bucket } },
  }),
})
export const undo = Norn.action(app, {
  id: "undo",
  pins: { bucket: Bucket, orig: Posting },
  produces: { rev: Posting },
  reverses: { target: "orig", produced: "rev" },
  decide: (ctx) => ({
    write: { rev: { tag: "ok", amount: ctx.orig.amount, bucket: ctx.bucket } },
  }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [open_bucket, post, undo] } })"#;

const LEDGER_V2_CHANGED_FILTER: &str = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({
  namespace: "vault",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "vault.ops",
})
export const Bucket = Norn.object(app, {
  name: "Bucket",
  implements: ["core.Document"],
  properties: {
    currency: T.enum(["USD", "EUR"]),
    active_count: T.derivedCount({
      from: "vault.Posting",
      via: "bucket",
      where: (row) => !row.is_reversal && row.tag === "ok",
      hi: 10000,
    }),
    balance: T.derivedSum({
      from: "vault.Posting",
      via: "bucket",
      field: "amount",
      type: T.decimal({
        scale: 2,
        lo: "-100000.00",
        hi: "100000.00",
        currencySource: { links: [], property: "currency" },
        additivity: { kind: "additive" },
      }),
      negateWhen: (row) => row.is_reversal,
    }),
  },
})
export const Posting = Norn.object(app, {
  name: "Posting",
  implements: ["core.Document"],
  reversible: { order: "latest_first", parent: "bucket" },
  properties: {
    tag: T.text({ maxBytes: 32 }),
    amount: T.decimal({
      scale: 2,
      lo: "0.01",
      hi: "10000.00",
      currencySource: { links: ["bucket"], property: "currency" },
      additivity: { kind: "additive" },
    }),
  },
  links: {
    bucket: T.link(Bucket, "one"),
  },
})
export const open_bucket = Norn.action(app, {
  id: "open_bucket",
  produces: { bucket: Bucket },
  input: { currency: T.enum(["USD", "EUR"]) },
  decide: (ctx) => ({
    write: { bucket: { currency: ctx.input.currency } },
  }),
})
export const post = Norn.action(app, {
  id: "post",
  pins: { bucket: Bucket },
  produces: { posting: Posting },
  input: { amount: T.decimal({ scale: 2, lo: "0.01", hi: "10000.00" }) },
  decide: (ctx) => ({
    write: { posting: { tag: "ok", amount: ctx.input.amount, bucket: ctx.bucket } },
  }),
})
export const undo = Norn.action(app, {
  id: "undo",
  pins: { bucket: Bucket, orig: Posting },
  produces: { rev: Posting },
  reverses: { target: "orig", produced: "rev" },
  decide: (ctx) => ({
    write: { rev: { tag: "ok", amount: ctx.orig.amount, bucket: ctx.bucket } },
  }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [open_bucket, post, undo] } })"#;

const BOOKS: &str = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({
  namespace: "books",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "books.ops",
})
const Amount = T.int({ lo: -1000, hi: 1000 })
export const Line = Norn.object(app, {
  name: "Line",
  implements: ["core.Document"],
  properties: { row_id: T.text({ maxBytes: 64 }), position: T.int({ lo: 1, hi: 5 }), amount: Amount },
})
export const Entry = Norn.object(app, {
  name: "Entry",
  implements: ["core.Document"],
  immutable: true,
  reversible: { order: "any" },
  ownedRows: { lines: { of: Line, max: 5 } },
  properties: { amount: Amount, currency: T.enum(["USD", "EUR"]) },
})
export const opposite_amount = Norn.law(app, {
  id: "opposite_amount",
  on: Entry,
  invariant: (row) => !row.is_reversal || row.amount === 0 - E.orElse(row.reverses.amount, 0),
})
export const same_currency = Norn.law(app, {
  id: "same_currency",
  on: Entry,
  invariant: (row) => !row.is_reversal || row.currency === E.orElse(row.reverses.currency, "USD"),
})
export const post = Norn.action(app, {
  id: "post",
  produces: { entry: Entry },
  ownedRows: { entry: { lines: "lines" } },
  input: { amount: Amount, currency: T.enum(["USD", "EUR"]) },
  decide: (ctx) => ({ write: { entry: { amount: ctx.input.amount, currency: ctx.input.currency } } }),
})
export const undo = Norn.action(app, {
  id: "undo",
  pins: { original: Entry },
  produces: { reversal: Entry },
  ownedRows: { reversal: { lines: "lines" } },
  reverses: { target: "original", produced: "reversal" },
  input: { amount: Amount, currency: T.enum(["USD", "EUR"]) },
  decide: (ctx) => ({ write: { reversal: { amount: ctx.input.amount, currency: ctx.input.currency } } }),
})
export const correct = Norn.action(app, {
  id: "correct",
  pins: { entry: Entry },
  ownedRows: { entry: { lines: "lines" } },
  input: {},
  decide: (ctx) => ({ write: {} }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [post, undo, correct] } })"#;

fn ids(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn run_runtime_case(case: u8) -> Result<(), String> {
    let dir = map_err(tempfile::tempdir())?;
    let db = dir.path().join("cell.db");
    let mut h = Harness::open(LEDGER_V1, &db)?;

    if case != 2 {
        let open_res = map_err(h.run_action(
            "vault.open_bucket.action",
            "open-1",
            &ids(&[("bucket", "b1")]),
            &json!({ "currency": "USD" }),
        )?)?;
        assert!(matches!(open_res, ActionOutcome::Committed { .. }));
    }

    if case == 0 {
        let p1 = map_err(h.run_action(
            "vault.post.action",
            "post-1",
            &ids(&[("bucket", "b1"), ("posting", "e1")]),
            &json!({ "amount": "12.50" }),
        )?)?;
        assert!(matches!(p1, ActionOutcome::Committed { .. }));

        let p2 = map_err(h.run_action(
            "vault.post.action",
            "post-2",
            &ids(&[("bucket", "b1"), ("posting", "e2")]),
            &json!({ "amount": "7.50" }),
        )?)?;
        assert!(matches!(p2, ActionOutcome::Committed { .. }));

        let bucket_state = map_err(h.cell.load(&FactKey::new("vault.Bucket", "b1")))?;
        let bvals = some(bucket_state.values.as_ref(), "bucket vals")?;
        assert_eq!(bvals.get("active_count"), Some(&RuntimeValue::from(2_i64)));
        assert_eq!(bvals.get("balance"), Some(&dec("20.00")?));

        let out_of_order = h.run_action(
            "vault.undo.action",
            "undo-bad",
            &ids(&[("bucket", "b1"), ("orig", "e1"), ("rev", "r-bad")]),
            &json!({}),
        )?;
        assert!(
            out_of_order.is_err(),
            "non-head latest_first reversal must be refused"
        );

        let undo2 = map_err(h.run_action(
            "vault.undo.action",
            "undo-2",
            &ids(&[("bucket", "b1"), ("orig", "e2"), ("rev", "r2")]),
            &json!({}),
        )?)?;
        assert!(matches!(undo2, ActionOutcome::Committed { .. }));

        let bvals2 = some(
            map_err(h.cell.load(&FactKey::new("vault.Bucket", "b1")))?.values,
            "bucket vals 2",
        )?;
        assert_eq!(bvals2.get("active_count"), Some(&RuntimeValue::from(1_i64)));
        assert_eq!(bvals2.get("balance"), Some(&dec("12.50")?));

        let undo1 = map_err(h.run_action(
            "vault.undo.action",
            "undo-1",
            &ids(&[("bucket", "b1"), ("orig", "e1"), ("rev", "r1")]),
            &json!({}),
        )?)?;
        assert!(matches!(undo1, ActionOutcome::Committed { .. }));

        let bvals3 = some(
            map_err(h.cell.load(&FactKey::new("vault.Bucket", "b1")))?.values,
            "bucket vals 3",
        )?;
        assert_eq!(bvals3.get("active_count"), Some(&RuntimeValue::from(0_i64)));
        assert_eq!(bvals3.get("balance"), Some(&dec("0.00")?));

        let double_undo = h.run_action(
            "vault.undo.action",
            "undo-dup",
            &ids(&[("bucket", "b1"), ("orig", "e1"), ("rev", "r1b")]),
            &json!({}),
        )?;
        assert!(double_undo.is_err(), "double reversal must be refused");
    } else if case == 1 {
        let p1 = map_err(h.run_action(
            "vault.post.action",
            "post-mig",
            &ids(&[("bucket", "b1"), ("posting", "e1")]),
            &json!({ "amount": "5.00" }),
        )?)?;
        assert!(matches!(p1, ActionOutcome::Committed { .. }));

        let (docs_v2, _) = map_err(compile_and_check(LEDGER_V2_CHANGED_FILTER))?;
        let (model_v2, _, install_v2) = map_err(installable(docs_v2))?;
        let mig = h.cell.install_definitions(model_v2, install_v2, Some(1));
        assert!(
            mig.is_err(),
            "changing derived aggregate filter on non-empty table must be refused"
        );
    } else if case == 2 {
        let (docs_v2, _) = map_err(compile_and_check(LEDGER_V2_CHANGED_FILTER))?;
        let (model_v2, _, install_v2) = map_err(installable(docs_v2))?;
        let mig = h
            .cell
            .install_definitions(model_v2.clone(), install_v2, Some(1));
        assert!(
            mig.is_ok(),
            "changing derived aggregate filter on empty child table should succeed: {mig:?}"
        );
        drop(h);
        let reopened = Cell::open(
            &db,
            model_v2,
            StoreOptions::default(),
            "example/dev",
            |_| RuntimeObject::new(),
        );
        assert!(
            reopened.is_ok(),
            "reopening cell with persisted derived/reversal contracts must match model hash: {reopened:?}"
        );
    } else {
        let any_src = LEDGER_V1.replace(
            r#"reversible: { order: "latest_first", parent: "bucket" },"#,
            r#"reversible: { order: "any" },"#,
        );
        let any_dir = map_err(tempfile::tempdir())?;
        let mut ah = Harness::open(&any_src, &any_dir.path().join("any.db"))?;
        let _ = map_err(ah.run_action(
            "vault.open_bucket.action",
            "any-open",
            &ids(&[("bucket", "b1")]),
            &json!({ "currency": "USD" }),
        )?)?;
        let _ = map_err(ah.run_action(
            "vault.post.action",
            "any-p1",
            &ids(&[("bucket", "b1"), ("posting", "e1")]),
            &json!({ "amount": "12.50" }),
        )?)?;
        let _ = map_err(ah.run_action(
            "vault.post.action",
            "any-p2",
            &ids(&[("bucket", "b1"), ("posting", "e2")]),
            &json!({ "amount": "7.50" }),
        )?)?;
        let undo_older = map_err(ah.run_action(
            "vault.undo.action",
            "any-undo-e1",
            &ids(&[("bucket", "b1"), ("orig", "e1"), ("rev", "r1")]),
            &json!({}),
        )?)?;
        assert!(matches!(undo_older, ActionOutcome::Committed { .. }));
        let bvals = some(
            map_err(ah.cell.load(&FactKey::new("vault.Bucket", "b1")))?.values,
            "any bucket vals",
        )?;
        assert_eq!(bvals.get("active_count"), Some(&RuntimeValue::from(1_i64)));
        assert_eq!(bvals.get("balance"), Some(&dec("7.50")?));
        let dup = ah.run_action(
            "vault.undo.action",
            "any-undo-dup",
            &ids(&[("bucket", "b1"), ("orig", "e1"), ("rev", "r1b")]),
            &json!({}),
        )?;
        assert!(dup.is_err(), "double reversal in any order must be refused");
    }
    Ok(())
}

#[test]
fn derived_aggregates_and_latest_first_reversals_execute_and_guard_migrations() {
    check_property([0_u8, 1, 2, 3], |case| {
        let res = run_runtime_case(case);
        assert!(res.is_ok(), "{res:?}");
    });
}

fn posts_stay_within_the_law_of_their_bucket(small: bool) -> Result<(), String> {
    let source = LEDGER_V1
        .replacen(
            "export const Posting",
            r#"export const Small = Norn.object(app, {
  name: "Small",
  extends: Bucket,
  implements: ["core.Document"],
  properties: {},
})
export const Posting"#,
            1,
        )
        .replacen(
            "  implements: [\"core.Document\"],\n",
            "  implements: [\"core.Document\"],\n  invariants: { one_posting: (row) => row.active_count <= 1 },\n",
            1,
        )
        .replacen(
            "export const post =",
            r#"export const open_small = Norn.action(app, {
  id: "open_small",
  produces: { bucket: Small },
  input: { currency: T.enum(["USD", "EUR"]) },
  decide: (ctx) => ({
    write: { bucket: { currency: ctx.input.currency } },
  }),
})
export const post ="#,
            1,
        )
        .replacen("[open_bucket,", "[open_bucket, open_small,", 1);
    let dir = map_err(tempfile::tempdir())?;
    let mut h = Harness::open(&source, &dir.path().join("cell.db"))?;
    let (open, kind) = if small {
        ("vault.open_small.action", "vault.Small")
    } else {
        ("vault.open_bucket.action", "vault.Bucket")
    };
    let opened = h.run_action(
        open,
        "open",
        &ids(&[("bucket", "b1")]),
        &json!({ "currency": "USD" }),
    )?;
    assert!(opened.is_ok(), "{small} {opened:?}");
    for (event, fits) in [("e1", !small), ("e2", false)] {
        let posted = h.run_action(
            "vault.post.action",
            event,
            &ids(&[("bucket", "b1"), ("posting", event)]),
            &json!({ "amount": "1.00" }),
        )?;
        assert_eq!(posted.is_ok(), fits, "small {small} {event} {posted:?}");
        let held = map_err(h.cell.load(&FactKey::new(kind, "b1")))?;
        let held = some(held.values, "bucket")?;
        assert_eq!(
            held.get("active_count"),
            Some(&RuntimeValue::from(i64::from(!small))),
            "small {small} {event}"
        );
    }
    Ok(())
}

#[test]
fn a_total_the_kernel_keeps_is_held_to_the_law_of_its_record() {
    check_property([false, true], |small| {
        let found = posts_stay_within_the_law_of_their_bucket(small);
        assert!(found.is_ok(), "{small} {found:?}");
    });
}

fn an_entry_is_undone_exactly(
    never_changes: bool,
    amount: i64,
    currency: &str,
) -> Result<(), String> {
    let source = if never_changes {
        BOOKS.to_owned()
    } else {
        BOOKS.replacen("  immutable: true,\n", "", 1)
    };
    let dir = map_err(tempfile::tempdir())?;
    let mut h = Harness::open(&source, &dir.path().join("cell.db"))?;
    let case = format!("{never_changes} {amount} {currency}");
    let posted = h.run_action(
        "books.post.action",
        "post",
        &ids(&[("entry", "e1")]),
        &json!({ "amount": 10, "currency": "USD", "lines": [{ "amount": 10 }] }),
    )?;
    assert!(posted.is_ok(), "{case} {posted:?}");
    let correct = |h: &mut Harness, entry: &str, attempt: &str| {
        h.run_action(
            "books.correct.action",
            attempt,
            &ids(&[("entry", entry)]),
            &json!({ "lines": [{ "amount": 9 }] }),
        )
    };
    let corrected = correct(&mut h, "e1", "correct-before")?;
    let refused = corrected
        .as_ref()
        .is_err_and(|why| why.starts_with("commit.immutable_object"));
    assert!(
        refused == never_changes && corrected.is_err() == refused,
        "{case} {corrected:?}"
    );
    let input = json!({ "amount": amount, "currency": currency, "lines": [{ "amount": amount }] });
    let is_exact = amount == -10 && currency == "USD";
    for (reversal, fits) in [("r1", is_exact), ("r2", false)] {
        let undone = h.run_action(
            "books.undo.action",
            reversal,
            &ids(&[("original", "e1"), ("reversal", reversal)]),
            &input,
        )?;
        assert_eq!(undone.is_ok(), fits, "{case} {reversal} {undone:?}");
    }
    let held = map_err(h.cell.load(&FactKey::new("books.Entry", "e1")))?;
    let held = some(held.values, "entry")?;
    assert_eq!(held.get("reversed"), Some(&is_exact.into()), "{case}");
    if is_exact {
        for entry in ["e1", "r1"] {
            let corrected = correct(&mut h, entry, entry)?;
            let expected = if never_changes {
                "commit.immutable_object"
            } else {
                "violates reversal discipline"
            };
            assert!(
                corrected.as_ref().is_err_and(|why| why.contains(expected)),
                "{case} {entry} {corrected:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn an_entry_is_undone_once_and_exactly_and_then_stays_as_it_is() {
    let domain = [false, true].into_iter().flat_map(|never_changes| {
        [-10, -9, 10].into_iter().flat_map(move |amount| {
            ["USD", "EUR"].map(|currency| (never_changes, amount, currency))
        })
    });
    check_property(domain, |(never_changes, amount, currency)| {
        let found = an_entry_is_undone_exactly(never_changes, amount, currency);
        assert!(found.is_ok(), "{found:?}");
    });
}
