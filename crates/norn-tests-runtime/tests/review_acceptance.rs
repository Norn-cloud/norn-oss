use norn_cell::{InstalledDefinitionInput, Model, StoreOptions};
use norn_ir::{RuntimeObject, RuntimeValue, provenance::FactRef};
use norn_kernel::action_commit::v2_exec::{
    V2Policy,
    review::{Finding, Stopped, accept_stored, propose_current},
};
use norn_kernel::{
    CellCommit, CellHost, FactKey, FactMutation, FactVersion, FactWrite, LinkKey, LinkMutation,
    LinkWrite, LogicalTime,
};
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, from_value, json};

use super::review_journey::{
    Cell, RECORDED, ResultOf, Reviewer, accepted, action, call, claim, definitions,
};

const FIXTURE: &str = include_str!("../../norn-authoring/tests/fixtures/v2/dx/review_linked.ts");

#[derive(Debug, Clone, PartialEq, Eq)]
struct Values {
    amount: i64,
    tariff_fee: i64,
    tariff_hold: i64,
    tariff_note: i64,
    payment_fee: i64,
    payment_hold: i64,
    payment_note: i64,
    scan_note: i64,
}

fn put(cell: &mut Cell, key: &FactKey, values: Value, links: Vec<LinkWrite>) -> ResultOf<()> {
    let expected = cell.load(key)?.version;
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: key.clone(),
            expected,
            mutation: FactMutation::Put {
                values: from_value(values)?,
            },
        }],
        links,
        ..CellCommit::empty()
    })?;
    Ok(())
}

fn store(cell: &mut Cell, from: Option<&Values>, to: &Values) -> ResultOf<()> {
    let changed = |same: fn(&Values, &Values) -> bool| from.is_none_or(|from| !same(from, to));
    if changed(|a, b| (a.amount, a.scan_note) == (b.amount, b.scan_note)) {
        let graph = json!({"claims":[
            claim("amount", "amount_minor", &json!(to.amount)),
            claim("ref", "reference", &json!("p")),
        ]});
        let scan = FactKey::new("sample.Scan", "scan");
        put(
            cell,
            &scan,
            json!({"graph": graph.to_string(), "note": to.scan_note}),
            Vec::new(),
        )?;
    }
    if changed(|a, b| {
        (a.tariff_fee, a.tariff_hold, a.tariff_note) == (b.tariff_fee, b.tariff_hold, b.tariff_note)
    }) {
        let tariff = FactKey::new("sample.Tariff", "t");
        put(
            cell,
            &tariff,
            json!({"fee": to.tariff_fee, "hold": to.tariff_hold, "note": to.tariff_note}),
            Vec::new(),
        )?;
    }
    if changed(|a, b| {
        (a.payment_fee, a.payment_hold, a.payment_note)
            == (b.payment_fee, b.payment_hold, b.payment_note)
    }) {
        let payment = FactKey::new("sample.Payment", "p");
        let tariff = LinkWrite {
            key: LinkKey::new(
                payment.clone(),
                "tariff",
                FactKey::new("sample.Tariff", "t"),
            ),
            expected: FactVersion::ABSENT,
            mutation: LinkMutation::Add {
                values: RuntimeObject::new(),
            },
        };
        put(
            cell,
            &payment,
            json!({"allocated": 0, "fee": to.payment_fee, "hold": to.payment_hold, "note": to.payment_note}),
            from.is_none().then_some(tariff).into_iter().collect(),
        )?;
    }
    Ok(())
}

fn stored(
    dir: &tempfile::TempDir,
    (model, install): (&Model, &InstalledDefinitionInput),
    values: &Values,
) -> ResultOf<Cell> {
    let mut cell = Cell::open(
        &dir.path().join("cell.db"),
        model.clone(),
        StoreOptions::default(),
        "example/dev",
        |_| RuntimeObject::new(),
    )?;
    cell.install_definitions(model.clone(), install.clone(), Some(0))?;
    cell.advance_to(LogicalTime::from_millis(100));
    store(&mut cell, None, values)?;
    Ok(cell)
}

#[test]
fn an_acceptance_holds_exactly_while_what_it_shows_is_unchanged() -> ResultOf<()> {
    let (model, artifacts, install) = definitions(FIXTURE)?;
    let auth = Reviewer(V2Policy::from_artifacts(&artifacts)?);
    let catalog = model
        .type_catalog()
        .with_governing_laws(model.law_artifacts());
    let spec = action(&artifacts, "allocate")?;
    let template = call(&spec, "sample.allocate.action", "review");
    let source = FactRef::new("sample.Scan", "scan", 1);
    norn_testkit::assert_hegel(48, |tc| {
        let small = || tc.draw(gs::integers::<i64>().min_value(0).max_value(2));
        let values = || Values {
            amount: small(),
            tariff_fee: small(),
            tariff_hold: small(),
            tariff_note: small(),
            payment_fee: small(),
            payment_hold: small(),
            payment_note: small(),
            scan_note: small(),
        };
        let shown = values();
        let later: Vec<Values> = (0..tc.draw(gs::integers::<u8>().max_value(3)))
            .map(|_| values())
            .collect();
        let run = || -> ResultOf<(bool, bool, bool)> {
            let dir = tempfile::tempdir()?;
            let mut cell = stored(&dir, (&model, &install), &shown)?;
            let propose = |cell: &mut Cell| {
                propose_current(cell, &catalog, &template, &auth, &source)
                    .map_err(|finding| format!("{finding:?}"))
            };
            let first = propose(&mut cell)?;
            let mut now = shown.clone();
            for next in &later {
                store(&mut cell, Some(&now), next)?;
                now = next.clone();
            }
            let second = propose(&mut cell)?;
            let same = first.acceptance == second.acceptance;
            let code = first.acceptance.ok_or("no acceptance")?;
            let accepted = match accept_stored(
                &mut cell,
                &catalog,
                &template,
                &auth,
                &source,
                accepted(&code),
            ) {
                Ok(_) => true,
                Err(Stopped::Found(Finding::StaleEvidence)) => false,
                Err(finding) => return Err(format!("{finding:?}").into()),
            };
            let unchanged = (
                now.amount,
                now.tariff_fee,
                now.payment_fee,
                now.payment_hold,
            ) == (
                shown.amount,
                shown.tariff_fee,
                shown.payment_fee,
                shown.payment_hold,
            );
            if accepted {
                let noted = Values {
                    scan_note: now.scan_note.saturating_add(1),
                    ..now.clone()
                };
                store(&mut cell, Some(&now), &noted)?;
            }
            let answered = !accepted
                || propose(&mut cell)?
                    .replay_binding()
                    .is_some_and(|(_, recorded)| recorded == RECORDED);
            Ok((same == unchanged, accepted == unchanged, answered))
        };
        assert_eq!(
            run().map_err(|error| error.to_string()),
            Ok((true, true, true)),
            "{shown:?} {later:?}"
        );
    });
    Ok(())
}

fn with_source(marked: bool, released: bool) -> ResultOf<String> {
    let edits = [
        ("import { Norn, T }", "import { Norn, T, marking }", true),
        (
            "hi: 9 }), note: T.int({ lo: 0, hi: 9 }) },\n})\n\nexport const Payment",
            "hi: 9 }), note: marking(\"sample.count\", T.int({ lo: 0, hi: 9 })) },\n})\n\nexport const Payment",
            true,
        ),
        (
            "properties: { fee: T.int({ lo: 0, hi: 9 })",
            "properties: { fee: marking(\"sample.count\", T.int({ lo: 0, hi: 9 }))",
            marked,
        ),
        (
            "fee: ctx.payment.tariff.fee",
            "fee: Norn.declassify(ctx.payment.tariff.fee, \"sample.count\", \"scoring\")",
            released,
        ),
        (
            "roles: [\"reviewer\"]",
            "roles: [\"reviewer\"], declassify: { reviewer: [\"sample.count\"] }",
            true,
        ),
    ];
    let mut source = FIXTURE.to_owned();
    for (from, to, wanted) in edits {
        if source.matches(from).count() != 1 {
            return Err(format!("the fixture has no single {from}").into());
        }
        if wanted {
            source = source.replace(from, to);
        }
    }
    Ok(source)
}

#[test]
fn a_result_is_shown_exactly_when_nothing_marked_went_into_it() -> ResultOf<()> {
    let mut variants = Vec::new();
    for (marked, released) in [(false, false), (false, true), (true, true), (true, false)] {
        let (model, artifacts, install) = definitions(&with_source(marked, released)?)?;
        let policy = V2Policy::from_artifacts(&artifacts)?;
        variants.push((
            (marked, released),
            (model, install),
            Reviewer(policy),
            action(&artifacts, "allocate")?,
        ));
    }
    let source = FactRef::new("sample.Scan", "scan", 1);
    norn_testkit::assert_hegel(24, |tc| {
        let at = tc.draw(
            gs::integers::<usize>()
                .min_value(0)
                .max_value(variants.len().saturating_sub(1)),
        );
        let small = || tc.draw(gs::integers::<i64>().min_value(0).max_value(5));
        let values = Values {
            amount: small(),
            tariff_fee: small(),
            tariff_hold: small(),
            tariff_note: small(),
            payment_fee: small(),
            payment_hold: small(),
            payment_note: small(),
            scan_note: small(),
        };
        let run = || -> ResultOf<_> {
            let ((marked, released), (model, install), auth, spec) =
                variants.get(at).ok_or("variant")?;
            let catalog = model
                .type_catalog()
                .with_governing_laws(model.law_artifacts());
            let template = call(spec, "sample.allocate.action", "review");
            let dir = tempfile::tempdir()?;
            let mut cell = stored(&dir, (model, install), &values)?;
            let proposal = propose_current(&mut cell, &catalog, &template, auth, &source);
            if *marked && !released {
                return Ok(!proposal.is_ok_and(|proposal| proposal.acceptance.is_some()));
            }
            let proposal = proposal.map_err(|finding| format!("{finding:?}"))?;
            let result = proposal.result.get("payment").ok_or("no result")?;
            let withheld = proposal.not_revealed.get("payment");
            let fee = (!marked).then(|| RuntimeValue::from(values.tariff_fee));
            Ok(proposal.acceptance.is_some()
                && result.get("allocated") == Some(&RuntimeValue::from(values.amount))
                && result.get("fee") == fee.as_ref()
                && withheld.is_some_and(|names| names.iter().any(|name| name == "fee")) == *marked)
        };
        assert_eq!(
            run().map_err(|error| error.to_string()),
            Ok(true),
            "{at} {values:?}"
        );
    });
    Ok(())
}
