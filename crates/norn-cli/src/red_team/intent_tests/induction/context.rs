use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::super::journal::{find, s};
use super::super::preservation::check_grades;
use super::{Result, check, components::assert_local_grades};

const ACTOR_LAW: &str = "desk.actor_present";
const DUE_LAW: &str = "desk.due_after_opened";
const LAWS: [&str; 2] = [ACTOR_LAW, DUE_LAW];
const FIELDS: [&str; 3] = ["actor", "due", "opened"];
const BASE_WRITERS: [&str; 2] = ["desk.create", "desk.reschedule"];
const EXTENDED_WRITERS: [&str; 3] = ["desk.create", "desk.reassign", "desk.reschedule"];

const ACTOR_NONEMPTY_LAW: &str = "E.len(E.trim(r.actor)) > 0";
const ACTOR_NONEMPTY_GUARD: &str = "E.len(E.trim(ctx.actor.id)) === 0";
const CREATE_DUE_GUARD: &str = "ctx.input.due < ctx.today";
const RESCHEDULE_DUE_GUARD: &str = "ctx.input.due < ctx.ticket.opened";
const REASSIGN_DUE_GUARD: &str = "ctx.ticket.due < ctx.today";
const PRE_EPOCH_TODAY_GUARD: &str = r#"ctx.today >= E.date("1970-01-01")"#;
const PRE_EPOCH_STRICT_GUARD: &str = r#"ctx.today > E.date("1969-12-31")"#;
const NOW_GUARD: &str = "ctx.now !== ctx.now";

struct Spec<'a> {
    timezone: Option<&'a str>,
    actor_invariant: &'a str,
    create_guards: &'a [&'a str],
    reschedule_guards: &'a [&'a str],
    reassign_guards: Option<&'a [&'a str]>,
}

fn refuse_block(conds: &[&str]) -> (&'static str, String) {
    if conds.is_empty() {
        return ("", String::new());
    }
    let list = conds
        .iter()
        .map(|cond| format!("Norn.refuseIf({cond}, invalid)"))
        .collect::<Vec<_>>()
        .join(", ");
    (" refusal: [invalid],", format!(" refuse: [{list}],"))
}

fn ticket_source(spec: &Spec<'_>) -> String {
    let tz = match spec.timezone {
        Some(zone) => format!(r#" timezone: "{zone}","#),
        None => String::new(),
    };
    let (cr, cf) = refuse_block(spec.create_guards);
    let (rr, rf) = refuse_block(spec.reschedule_guards);
    let (extra_decl, grants) = match spec.reassign_guards {
        Some(guards) => {
            let (xr, xf) = refuse_block(guards);
            (
                format!(
                    r#"
export const reassign = Norn.action(desk, {{
  id: "reassign", pins: {{ ticket: Ticket }},{xr}
  decide: (ctx) => ({{{xf} write: {{ ticket: {{ actor: ctx.actor.id, opened: ctx.today }} }} }}),
}})"#
                ),
                "create, reschedule, reassign",
            )
        }
        None => (String::new(), "create, reschedule"),
    };
    let actor_invariant = spec.actor_invariant;
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const desk = Norn.domain({{ namespace: "desk", version: "1.0.0",{tz} scope: ["org", "environment"], access: "desk.access" }})
export const Ticket = Norn.object(desk, {{
  name: "Ticket", implements: ["core.Process"],
  properties: {{
    actor: T.text({{ maxBytes: 256 }}),
    opened: T.date(),
    due: T.date(),
  }},
}})
export const actorPresent = Norn.law(desk, {{
  id: "actor_present", on: Ticket,
  invariant: (r) => {actor_invariant},
}})
export const dueAfterOpened = Norn.law(desk, {{
  id: "due_after_opened", on: Ticket,
  invariant: (r) => r.due >= r.opened,
}})
export const invalid = Norn.refusal(desk, {{ code: "invalid", status: "precondition" }})
export const create = Norn.action(desk, {{
  id: "create", produces: {{ ticket: Ticket }},{cr}
  input: {{ due: Ticket.properties.due }},
  decide: (ctx) => ({{{cf} write: {{ ticket: {{ actor: ctx.actor.id, opened: ctx.today, due: ctx.input.due }} }} }}),
}})
export const reschedule = Norn.action(desk, {{
  id: "reschedule", pins: {{ ticket: Ticket }},{rr}
  input: {{ due: Ticket.properties.due }},
  decide: (ctx) => ({{{rf} write: {{ ticket: {{ due: ctx.input.due }} }} }}),
}}){extra_decl}
export const access = Norn.access(desk, {{ id: "access", roles: ["editor"], grants: {{ editor: [{grants}] }} }})"#
    )
}

fn assert_proved(source: &str, writers: &[&str]) -> Result<BTreeMap<&'static str, String>> {
    let report = check(source, true)?;
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    assert_eq!(
        report.pointer("/obligations/intent/issues"),
        Some(&json!([]))
    );
    let row = find(
        &report,
        "/obligations/intent/objects",
        "/objectType",
        "desk.Ticket",
    )?;
    assert_eq!(s(row, "/status"), Some("checked-proof"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!(LAWS)));
    assert_eq!(row.get("writers"), Some(&json!(writers)));
    assert!(row.get("preservation").is_none(), "{row}");
    let digests = row
        .get("modelDigests")
        .and_then(Value::as_object)
        .ok_or("missing model digests")?;
    assert_eq!(digests.len(), LAWS.len());
    let mut models = BTreeMap::new();
    let mut distinct_models = BTreeSet::new();
    for law in LAWS {
        let digest = digests
            .get(law)
            .and_then(Value::as_str)
            .ok_or("missing law model digest")?;
        assert!(digest.starts_with("sha256:"));
        assert!(distinct_models.insert(digest));
        models.insert(law, digest.to_owned());
    }
    let analysis = row.get("analysis").ok_or("missing analysis")?;
    assert_eq!(s(analysis, "/method"), Some("affine-induction"));
    assert_eq!(
        analysis.get("witnessedWriters").and_then(Value::as_u64),
        Some(u64::try_from(writers.len())?)
    );
    assert_eq!(analysis.get("checkedFields"), Some(&json!(FIELDS)));
    assert_eq!(analysis.get("omittedRefusals"), Some(&json!({})));
    assert!(analysis.get("storageCertificates").is_none());
    let certs = analysis
        .get("writerCertificates")
        .and_then(Value::as_object)
        .ok_or("missing writer certificates")?;
    assert!(certs.keys().map(String::as_str).eq(writers.iter().copied()));
    let mut seen = BTreeSet::new();
    for &writer in writers {
        let by_law = certs
            .get(writer)
            .and_then(Value::as_object)
            .ok_or("missing writer certificates map")?;
        assert!(by_law.keys().map(String::as_str).eq(LAWS));
        for law in LAWS {
            let cert = by_law.get(law).ok_or("missing law certificate")?;
            let id = s(cert, "/certificate").ok_or("missing certificate digest")?;
            assert!(id.starts_with("sha256:"));
            assert!(
                cert.get("branches")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n > 0)
            );
            assert!(seen.insert(id), "duplicate certificate for {writer}/{law}");
        }
    }
    assert_eq!(Some(seen.len()), writers.len().checked_mul(LAWS.len()));
    assert_local_grades(source, &models)?;
    Ok(models)
}

fn assert_unknown(source: &str, writers: &[&str]) -> Result<()> {
    let report = check(source, true)?;
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    assert_eq!(
        report.pointer("/obligations/intent/issues"),
        Some(&json!([]))
    );
    let row = find(
        &report,
        "/obligations/intent/objects",
        "/objectType",
        "desk.Ticket",
    )?;
    assert_eq!(s(row, "/status"), Some("unknown"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!(LAWS)));
    assert_eq!(row.get("writers"), Some(&json!(writers)));
    assert_eq!(row.get("modelDigests"), Some(&json!({})));
    assert!(row.pointer("/analysis/writerCertificates").is_none());
    assert!(row.pointer("/analysis/witnessedWriters").is_none());
    assert!(s(row, "/analysis/reason").is_some_and(|why| !why.is_empty()));
    check_grades(source, LAWS.len())
}

#[test]
fn guarded_actor_and_today_writers_prove_and_bind_custom_writer() -> Result<()> {
    for timezone in [Some("UTC"), None] {
        let base = ticket_source(&Spec {
            timezone,
            actor_invariant: ACTOR_NONEMPTY_LAW,
            create_guards: &[ACTOR_NONEMPTY_GUARD, CREATE_DUE_GUARD],
            reschedule_guards: &[RESCHEDULE_DUE_GUARD],
            reassign_guards: None,
        });
        let base_models = assert_proved(&base, &BASE_WRITERS)?;
        let extended = ticket_source(&Spec {
            timezone,
            actor_invariant: ACTOR_NONEMPTY_LAW,
            create_guards: &[ACTOR_NONEMPTY_GUARD, CREATE_DUE_GUARD],
            reschedule_guards: &[RESCHEDULE_DUE_GUARD],
            reassign_guards: Some(&[ACTOR_NONEMPTY_GUARD, REASSIGN_DUE_GUARD]),
        });
        let extended_models = assert_proved(&extended, &EXTENDED_WRITERS)?;
        for law in LAWS {
            assert_ne!(extended_models.get(law), base_models.get(law));
        }
    }
    Ok(())
}

#[test]
fn unguarded_context_writes_invalidate_row_induction() -> Result<()> {
    type Names = &'static [&'static str];
    type Case = (Names, Names, Option<Names>, Names);
    let cases: [Case; 5] = [
        (
            &[CREATE_DUE_GUARD],
            &[RESCHEDULE_DUE_GUARD],
            None,
            &BASE_WRITERS,
        ),
        (
            &[ACTOR_NONEMPTY_GUARD],
            &[RESCHEDULE_DUE_GUARD],
            None,
            &BASE_WRITERS,
        ),
        (
            &[ACTOR_NONEMPTY_GUARD, CREATE_DUE_GUARD],
            &[],
            None,
            &BASE_WRITERS,
        ),
        (
            &[ACTOR_NONEMPTY_GUARD, CREATE_DUE_GUARD],
            &[RESCHEDULE_DUE_GUARD],
            Some(&[REASSIGN_DUE_GUARD]),
            &EXTENDED_WRITERS,
        ),
        (
            &[ACTOR_NONEMPTY_GUARD, CREATE_DUE_GUARD],
            &[RESCHEDULE_DUE_GUARD],
            Some(&[ACTOR_NONEMPTY_GUARD]),
            &EXTENDED_WRITERS,
        ),
    ];
    for (create_guards, reschedule_guards, reassign_guards, writers) in cases {
        let source = ticket_source(&Spec {
            timezone: Some("UTC"),
            actor_invariant: ACTOR_NONEMPTY_LAW,
            create_guards,
            reschedule_guards,
            reassign_guards,
        });
        assert_unknown(&source, writers)?;
    }
    Ok(())
}

#[test]
fn impossible_constructor_context_bounds_and_now_remain_unknown() -> Result<()> {
    let cases: [(&str, &[&str]); 5] = [
        (
            ACTOR_NONEMPTY_LAW,
            &[
                ACTOR_NONEMPTY_GUARD,
                CREATE_DUE_GUARD,
                PRE_EPOCH_TODAY_GUARD,
            ],
        ),
        (
            ACTOR_NONEMPTY_LAW,
            &[
                ACTOR_NONEMPTY_GUARD,
                CREATE_DUE_GUARD,
                PRE_EPOCH_STRICT_GUARD,
            ],
        ),
        (
            "E.len(r.actor) === 0",
            &["E.len(ctx.actor.id) > 0", CREATE_DUE_GUARD],
        ),
        (
            r#"r.actor === """#,
            &[r#"ctx.actor.id !== """#, CREATE_DUE_GUARD],
        ),
        (
            ACTOR_NONEMPTY_LAW,
            &[ACTOR_NONEMPTY_GUARD, CREATE_DUE_GUARD, NOW_GUARD],
        ),
    ];
    for (actor_invariant, create_guards) in cases {
        let source = ticket_source(&Spec {
            timezone: Some("UTC"),
            actor_invariant,
            create_guards,
            reschedule_guards: &[RESCHEDULE_DUE_GUARD],
            reassign_guards: None,
        });
        assert_unknown(&source, &BASE_WRITERS)?;
    }
    Ok(())
}
