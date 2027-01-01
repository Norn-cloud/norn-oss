use std::collections::{BTreeMap, BTreeSet};

use norn_authoring::{EnvelopeOptions, v2};
use norn_cell::{Model, StoreOptions};
use norn_checker::law_honesty::LawProofStatus;
use norn_checker::obligations::prove::prove_artifact_set;
use norn_checker::{EntityArtifactSetContext, check_artifact_set};
use norn_ir::{ActionRoot, ArtifactEnvelope, RuntimeObject};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionDenial, ActionOutcome, ActionReadAuthzRequest,
    ActionReadTypeAuthzRequest, CellCommit, CellHost, FactKey, FactMutation, FactVersion,
    FactWrite, LogicalTime, Refusable, commit_action,
};
use norn_testkit::finite::check_property;
use serde_json::{Value, from_value, json};

use super::review_journey::{Cell, ResultOf, call, installable};

struct OpenPolicy {
    policy: V2Policy,
    reveal: BTreeSet<String>,
    opens_outcome: bool,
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

    fn opens_outcome(&self) -> bool {
        self.opens_outcome
    }
}

fn compile_and_check(
    source: &str,
) -> ResultOf<(
    Vec<Value>,
    Vec<ArtifactEnvelope>,
    Vec<norn_checker::Diagnostic>,
)> {
    let output = match v2::compile_source("/fixture.ts", source, &v2::Options::default())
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
            source_path: "fixture.ts".to_owned(),
            ..EnvelopeOptions::default()
        },
    )?;
    let (_, artifacts, _) = installable(docs.clone())?;
    let registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    let diags = check_artifact_set(&artifacts, &context);
    Ok((docs, artifacts, diags))
}

struct CellHarness {
    _dir: tempfile::TempDir,
    cell: Cell,
    model: Model,
    auth: OpenPolicy,
    artifacts: Vec<ArtifactEnvelope>,
}

impl CellHarness {
    fn open(docs: Vec<Value>, reveal: &[&str], opens_outcome: bool) -> ResultOf<Self> {
        let (model, artifacts, install) = installable(docs)?;
        let policy = V2Policy::from_artifacts(&artifacts)?;
        let dir = tempfile::tempdir()?;
        let mut cell = Cell::open(
            &dir.path().join("cell.db"),
            model.clone(),
            StoreOptions::default(),
            "example/dev",
            |_| RuntimeObject::new(),
        )?;
        cell.install_definitions(model.clone(), install, Some(0))?;
        cell.advance_to(LogicalTime::from_millis(100));
        let auth = OpenPolicy {
            policy,
            reveal: reveal.iter().map(|s| (*s).to_owned()).collect(),
            opens_outcome,
        };
        Ok(Self {
            _dir: dir,
            cell,
            model,
            auth,
            artifacts,
        })
    }

    fn run_action(
        &mut self,
        artifact_id: &str,
        key: &str,
        ids: &BTreeMap<String, String>,
        input: &Value,
    ) -> ResultOf<Result<ActionOutcome, String>> {
        let spec = find_action(&self.artifacts, artifact_id)?;
        let mut request = call(&spec, artifact_id, key);
        request.actor = "clerk".into();
        request.input = from_value(json!({ "ids": ids, "input": input }))?;
        let catalog = self
            .model
            .type_catalog()
            .with_governing_laws(self.model.law_artifacts());
        let result = self.cell.with_definitions_version(1, |cell| {
            commit_action(cell, &catalog, &request, &self.auth)
        })?;
        Ok(result.map_err(|error| error.refusal().code))
    }
}

fn seed_object(cell: &mut Cell, ty: &str, id: &str, props: Value) -> ResultOf<()> {
    let values: RuntimeObject = from_value(props)?;
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(ty, id),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put { values },
        }],
        ..CellCommit::empty()
    })?;
    Ok(())
}

fn read_prop(cell: &Cell, ty: &str, id: &str, prop: &str) -> ResultOf<Option<Value>> {
    let Some(values) = cell.load(&FactKey::new(ty, id))?.values else {
        return Ok(None);
    };
    let value: Value = serde_json::to_value(values)?;
    Ok(value.get(prop).cloned())
}

fn find_action(artifacts: &[ArtifactEnvelope], artifact_id: &str) -> ResultOf<ActionRoot> {
    let doc = artifacts
        .iter()
        .find(|doc| doc.artifact_id == artifact_id)
        .ok_or("missing action artifact")?;
    Ok(doc.payload.to_json_value().decode()?)
}

fn vault_source(marked: bool, confidential_outcome: bool) -> String {
    let level_ty = if marked {
        r#"T.protected("vault.private", T.int({ lo: 0, hi: 100 }))"#
    } else {
        "T.int({ lo: 0, hi: 100 })"
    };
    let outcome_line = if confidential_outcome {
        r#"confidentialOutcome: ["vault.private"],"#
    } else {
        ""
    };
    let access_markings = if marked {
        r#"  reveal: { clerk: ["vault.private"] },
  declassify: { clerk: ["vault.private"] },"#
    } else {
        ""
    };
    format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const vault = Norn.domain({{ namespace: "vault", version: "1.0.0", scope: ["org", "environment"], access: "vault.ops" }})
export const Tank = Norn.object(vault, {{
  name: "Tank",
  implements: ["core.Document"],
  properties: {{ level: {level_ty} }},
  invariants: {{ nonneg: (t) => t.level >= 0 }},
}})
export const create = Norn.action(vault, {{
  id: "create",
  produces: {{ tank: Tank }},
  decide: (_ctx) => ({{ write: {{ tank: {{ level: 50 }} }} }}),
}})
export const drain = Norn.action(vault, {{
  id: "drain",
  pins: {{ tank: Tank }},
  {outcome_line}
  input: {{ amount: T.int({{ lo: 0, hi: 100 }}) }},
  decide: (ctx) => ({{ write: {{ tank: {{ level: ctx.tank.level - ctx.input.amount }} }} }}),
}})
export const ops = Norn.access(vault, {{
  id: "ops",
  grants: {{ clerk: [create, drain] }},
{access_markings}
}})"#
    )
}

fn verify_vault_mode(mode: u8) -> ResultOf<()> {
    let (marked, confidential, opens_outcome) = match mode {
        0 => (false, false, false),
        1 => (true, false, false),
        2 => (true, true, true),
        _ => (true, true, false),
    };
    let src = vault_source(marked, confidential);
    let (docs, artifacts, diags) = compile_and_check(&src)?;
    let has_ifc_err = diags
        .iter()
        .any(|d| d.is_error() && d.code.as_str() == "v2.ifc.flow");
    if marked && !confidential {
        assert!(has_ifc_err, "expected v2.ifc.flow refusal: {diags:#?}");
        return Ok(());
    }
    let errors: Vec<_> = diags.iter().filter(|d| d.is_error()).collect();
    assert!(errors.is_empty(), "expected admission: {errors:#?}");
    let proof = prove_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
    let proved = proof
        .law_receipts(&artifacts)
        .iter()
        .any(|r| r.law_id == "vault.tank.nonneg" && r.proof == LawProofStatus::CheckedProof);
    assert!(
        proved,
        "expected unclamped arithmetic to keep checked-proof"
    );

    let reveal: &[&str] = if marked { &["vault.private"] } else { &[] };
    let mut h = CellHarness::open(docs, reveal, opens_outcome)?;
    seed_object(&mut h.cell, "vault.Tank", "t1", json!({ "level": 40 }))?;

    let mut ids = BTreeMap::new();
    ids.insert("tank".to_owned(), "t1".to_owned());
    let ok_res = h.run_action(
        "vault.drain.action",
        "drain-ok",
        &ids,
        &json!({ "amount": 40 }),
    )?;
    assert!(matches!(ok_res, Ok(ActionOutcome::Committed { .. })));
    assert_eq!(
        read_prop(&h.cell, "vault.Tank", "t1", "level")?,
        Some(json!(0))
    );

    let before = h.cell.load(&FactKey::new("vault.Tank", "t1"))?;
    let bad_res = h.run_action(
        "vault.drain.action",
        "drain-over",
        &ids,
        &json!({ "amount": 1 }),
    )?;
    if confidential && !opens_outcome {
        let Ok(ActionOutcome::Committed { record, .. }) = bad_res else {
            return Err(format!("expected opaque confidential refusal, got {bad_res:?}").into());
        };
        assert_eq!(record.effect_kind(), Some("v2_confidential_refused"));
        assert_eq!(record.transition, "refused:core.out_of_range");
    } else {
        assert_eq!(
            bad_res.err().as_deref(),
            Some("core.out_of_range"),
            "expected exact core.out_of_range refusal for mode {mode}"
        );
    }
    let after = h.cell.load(&FactKey::new("vault.Tank", "t1"))?;
    assert_eq!(after.values, before.values);
    if confidential {
        assert_eq!(
            after.version,
            FactVersion(before.version.0.saturating_add(1))
        );
    } else {
        assert_eq!(after.version, before.version);
    }

    let replay = h.run_action(
        "vault.drain.action",
        "drain-ok",
        &ids,
        &json!({ "amount": 40 }),
    )?;
    assert!(matches!(replay, Ok(ActionOutcome::Replayed { .. })));
    Ok(())
}

#[test]
fn bounded_arithmetic_refuses_out_of_range_and_preserves_ifc_boundary() {
    check_property([0_u8, 1, 2, 3], |mode| {
        let outcome = verify_vault_mode(mode);
        assert!(outcome.is_ok(), "{outcome:?}");
    });
}

fn verify_non_blank_case(
    docs: &[Value],
    label: &str,
    subtitle: Option<&str>,
    should_commit: bool,
) -> ResultOf<()> {
    let mut h = CellHarness::open(docs.to_vec(), &[], false)?;
    seed_object(&mut h.cell, "desk.Tag", "t1", json!({ "label": "init" }))?;
    let mut ids = BTreeMap::new();
    ids.insert("tag".to_owned(), "t1".to_owned());
    let outcome = h.run_action(
        "desk.rename.action",
        "rename-1",
        &ids,
        &json!({ "label": label, "subtitle": subtitle }),
    )?;
    if should_commit {
        assert!(
            matches!(outcome, Ok(ActionOutcome::Committed { .. })),
            "expected commit for ({label:?}, {subtitle:?}), got {outcome:?}"
        );
        assert_eq!(
            read_prop(&h.cell, "desk.Tag", "t1", "label")?,
            Some(json!(label))
        );
    } else {
        assert_eq!(
            outcome.err().as_deref(),
            Some("core.out_of_range"),
            "expected core.out_of_range for ({label:?}, {subtitle:?})"
        );
        assert_eq!(
            read_prop(&h.cell, "desk.Tag", "t1", "label")?,
            Some(json!("init"))
        );
    }

    let mut direct = CellHarness::open(docs.to_vec(), &[], false)?;
    let direct_res = seed_object(
        &mut direct.cell,
        "desk.Tag",
        "t2",
        json!({ "label": label, "subtitle": subtitle }),
    );
    if should_commit {
        assert!(
            direct_res.is_ok(),
            "expected direct commit to accept ({label:?}, {subtitle:?}), got {direct_res:?}"
        );
        assert_eq!(
            read_prop(&direct.cell, "desk.Tag", "t2", "label")?,
            Some(json!(label))
        );
    } else {
        let err = direct_res
            .err()
            .ok_or("expected direct commit to refuse blank text")?;
        assert!(
            err.to_string().contains("does not match pattern"),
            "unexpected direct commit error for ({label:?}, {subtitle:?}): {err}"
        );
        assert_eq!(read_prop(&direct.cell, "desk.Tag", "t2", "label")?, None);
    }
    Ok(())
}

#[test]
fn non_blank_text_refuses_all_unicode_whitespace_and_admits_non_blank_saves() {
    let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "environment"], access: "desk.ops" })
export const Tag = Norn.object(desk, {
  name: "Tag",
  implements: ["core.Document"],
  properties: {
    label: T.text({ maxBytes: 32, nonBlank: true }),
    subtitle: T.option(T.text({ maxBytes: 32, nonBlank: true })),
  },
})
export const rename = Norn.action(desk, {
  id: "rename",
  pins: { tag: Tag },
  input: {
    label: T.text({ maxBytes: 32 }),
    subtitle: T.option(T.text({ maxBytes: 32 })),
  },
  decide: (ctx) => ({
    write: { tag: { label: ctx.input.label, subtitle: ctx.input.subtitle } },
  }),
})
export const ops = Norn.access(desk, { id: "ops", grants: { clerk: [rename] } })"#;

    let compiled = compile_and_check(src);
    let Ok((docs, _, diags)) = compiled else {
        assert!(compiled.is_ok(), "{compiled:?}");
        return;
    };
    let errors: Vec<_> = diags.iter().filter(|d| d.is_error()).collect();
    assert!(errors.is_empty(), "expected admission: {errors:#?}");

    let cases: [(&str, Option<&str>, bool); 15] = [
        ("", None, false),
        ("   ", None, false),
        ("\t\n\r", None, false),
        ("\u{0085}", None, false),
        ("\u{00A0}", None, false),
        ("\u{1680}", None, false),
        ("\u{2000}", None, false),
        ("\u{200A}", None, false),
        ("\u{2028}", None, false),
        ("\u{2029}", None, false),
        ("\u{202F}", None, false),
        ("\u{205F}", None, false),
        ("\u{3000}", None, false),
        (" a ", None, true),
        ("ok", Some("   "), false),
    ];

    check_property(cases, |(label, subtitle, should_commit)| {
        let outcome = verify_non_blank_case(&docs, label, subtitle, should_commit);
        assert!(outcome.is_ok(), "{outcome:?}");
    });
}

fn verify_overlap_case(
    docs: &[Value],
    a_start: &str,
    a_end: &str,
    b_start: &str,
    b_end: &str,
    expected: Option<bool>,
) -> ResultOf<()> {
    let mut h = CellHarness::open(docs.to_vec(), &[], false)?;
    seed_object(
        &mut h.cell,
        "sched.Window",
        "w1",
        json!({ "start_at": a_start, "end_at": a_end, "overlapped": false }),
    )?;
    seed_object(
        &mut h.cell,
        "sched.Window",
        "w2",
        json!({ "start_at": b_start, "end_at": b_end, "overlapped": false }),
    )?;
    let mut ids = BTreeMap::new();
    ids.insert("a".to_owned(), "w1".to_owned());
    ids.insert("b".to_owned(), "w2".to_owned());
    let outcome = h.run_action("sched.check.action", "overlap-1", &ids, &json!({}))?;
    if let Some(expect_bool) = expected {
        assert!(
            matches!(outcome, Ok(ActionOutcome::Committed { .. })),
            "expected commit, got {outcome:?}"
        );
        assert_eq!(
            read_prop(&h.cell, "sched.Window", "w1", "overlapped")?,
            Some(json!(expect_bool))
        );
    } else {
        assert_eq!(
            outcome.err().as_deref(),
            Some("core.trap"),
            "expected core.trap for invalid interval"
        );
    }
    Ok(())
}

#[test]
fn intervals_overlap_evaluates_half_open_instants_and_traps_invalid_intervals() {
    let src = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const sched = Norn.domain({ namespace: "sched", version: "1.0.0", scope: ["org", "environment"], access: "sched.ops" })
export const Window = Norn.object(sched, {
  name: "Window",
  implements: ["core.Document"],
  properties: {
    start_at: T.instant(),
    end_at: T.instant(),
    overlapped: T.bool(),
  },
})
export const check = Norn.action(sched, {
  id: "check",
  pins: { a: Window, b: Window },
  decide: (ctx) => ({
    write: {
      a: {
        overlapped: E.intervalsOverlap(ctx.a.start_at, ctx.a.end_at, ctx.b.start_at, ctx.b.end_at),
      },
    },
  }),
})
export const ops = Norn.access(sched, { id: "ops", grants: { clerk: [check] } })"#;

    let compiled = compile_and_check(src);
    let Ok((docs, _, diags)) = compiled else {
        assert!(compiled.is_ok(), "{compiled:?}");
        return;
    };
    let errors: Vec<_> = diags.iter().filter(|d| d.is_error()).collect();
    assert!(errors.is_empty(), "expected admission: {errors:#?}");

    let cases: [(&str, &str, &str, &str, Option<bool>); 6] = [
        (
            "2026-06-01T10:00:00Z",
            "2026-06-01T12:00:00Z",
            "2026-06-01T11:00:00Z",
            "2026-06-01T13:00:00Z",
            Some(true),
        ),
        (
            "2026-06-01T10:00:00Z",
            "2026-06-01T12:00:00Z",
            "2026-06-01T12:00:00Z",
            "2026-06-01T14:00:00Z",
            Some(false),
        ),
        (
            "2026-06-01T10:00:00Z",
            "2026-06-01T11:00:00Z",
            "2026-06-01T12:00:00Z",
            "2026-06-01T13:00:00Z",
            Some(false),
        ),
        (
            "2026-06-01T12:00:00Z",
            "2026-06-01T10:00:00Z",
            "2026-06-01T11:00:00Z",
            "2026-06-01T13:00:00Z",
            None,
        ),
        (
            "2026-06-01T10:00:00Z",
            "2026-06-01T10:00:00Z",
            "2026-06-01T09:00:00Z",
            "2026-06-01T11:00:00Z",
            None,
        ),
        (
            "2026-06-01T09:00:00Z",
            "2026-06-01T11:00:00Z",
            "2026-06-01T10:00:00Z",
            "2026-06-01T10:00:00Z",
            None,
        ),
    ];

    check_property(cases, |(a_start, a_end, b_start, b_end, expected)| {
        let outcome = verify_overlap_case(&docs, a_start, a_end, b_start, b_end, expected);
        assert!(outcome.is_ok(), "{outcome:?}");
    });
}
