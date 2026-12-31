use super::{
    AdmittedSet, KernelRefusal, Room, admit_initial_base, admit_over, admit_with_base, fits,
};
use crate::change_lock::ChangeLock;
use hegel::generators as gs;
use norn_ir::ArtifactEnvelope;
use serde_json::json;
use std::collections::BTreeSet;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

const UNITS: &str = include_str!("../../../../registry/core/artifacts/core.units.json");
const TEN_MEBIBYTES: usize = 10_485_760;

fn units() -> Test<ArtifactEnvelope> {
    Ok(serde_json::from_str(UNITS)?)
}

fn entity(name: &str, padding: usize) -> Test<ArtifactEnvelope> {
    Ok(serde_json::from_value(json!({
        "irVersion": "0.1", "artifactId": format!("demo.{name}.entity"), "kind": "entity",
        "name": name, "namespace": "demo", "version": "1.0.0", "lifecycle": "draft",
        "scope": {"orgId": "org_demo", "environmentId": "dev"}, "dependencies": [],
        "provenance": {"source": "authoring_sdk", "sourcePath": "x".repeat(padding.saturating_add(1))},
        "payload": {"entityVersion": "2.0", "objectType": {
            "name": format!("demo.{name}"),
            "properties": [
                {"id": "label", "type": {"kind": "text"}, "constraints": {"maxLength": 1000}},
            ],
        }},
    }))?)
}

fn size(outcome: Result<AdmittedSet, KernelRefusal>) -> Test<usize> {
    let admitted = outcome.map_err(|refusal| format!("{refusal:?}"))?;
    Ok(admitted.canonical_set().len())
}

fn near(size: usize, place: usize) -> usize {
    [1, size.saturating_sub(1), size, size.saturating_add(1)]
        .get(place)
        .copied()
        .unwrap_or(place)
}

fn a_first_set(own: usize, padding: usize, place: usize) -> Test {
    let base = BTreeSet::from(["core.units".to_owned()]);
    let mut artifacts = vec![units()?];
    for index in 0..own {
        artifacts.push(entity(&format!("Item{index}"), padding)?);
    }
    let free = ChangeLock::default();
    let free = free.whenever_free();
    let bytes = size(admit_initial_base(&free, &artifacts))?;
    assert_eq!(size(admit_with_base(&free, &artifacts, &base))?, bytes);
    let limit = near(bytes, place);
    let limited = ChangeLock::at_most(limit);
    let limited = limited.whenever_free();
    for outcome in [
        admit_initial_base(&limited, &artifacts),
        admit_with_base(&limited, &artifacts, &base),
    ] {
        match outcome {
            Ok(admitted) => {
                assert_eq!(admitted.canonical_set().len(), bytes);
                assert!(bytes <= limit, "{bytes} at {limit}");
            }
            Err(KernelRefusal::TooLarge(told)) => {
                assert_eq!(told, limit);
                assert!(bytes > limit, "{bytes} at {limit}");
            }
            Err(other) => return Err(format!("{other:?}").into()),
        }
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(24))]
fn a_first_set_is_accepted_exactly_when_it_fits(tc: hegel::TestCase) {
    let own = tc.draw(crate::ints(0_usize, 3));
    let padding = tc.draw(crate::ints(0_usize, 400));
    let place = tc.draw(crate::ints(0_usize, 20_000));
    let place = if tc.draw(gs::booleans()) {
        place % 4
    } else {
        place
    };
    let outcome = a_first_set(own, padding, place);
    assert!(outcome.is_ok(), "{outcome:?}");
}

fn an_installed_text(types: usize, other: usize, number: &str, limit: usize) -> Test {
    let free = ChangeLock::default();
    let free = free.whenever_free();
    let own = (0..types)
        .map(|index| entity(&format!("Item{index}"), 0))
        .collect::<Test<Vec<_>>>()?;
    let artifacts = [vec![units()?], own.clone()].concat();
    let base = BTreeSet::from(["core.units".to_owned()]);
    let installed =
        admit_with_base(&free, &artifacts, &base).map_err(|refusal| format!("{refusal:?}"))?;
    let written = installed.canonical_set();
    let saved = written.replacen("\"maxLength\":1000", number, other);
    assert_eq!(saved == written, other == 0);
    let limited = ChangeLock::at_most(limit);
    let limited = limited.whenever_free();
    let receipt = Some(installed.receipt());
    assert_eq!(
        size(admit_over(&limited, &saved, receipt, &own))?,
        written.len()
    );
    for more in [entity("Note", 0)?, entity("Item0", 1)?] {
        let grown = admit_over(&limited, &saved, receipt, &[more]);
        assert!(
            matches!(grown, Err(KernelRefusal::TooLarge(told)) if told == limit),
            "{grown:?}"
        );
    }
    let mut broken = serde_json::to_value(entity("Broken", 0)?)?;
    let object = broken.pointer_mut("/payload/objectType").ok_or("no type")?;
    object["extends"] = json!("demo.Nowhere");
    let broken = [serde_json::from_value(broken)?];
    let first = [vec![units()?], broken.to_vec()].concat();
    for (turn, too_large) in [(&free, false), (&limited, true)] {
        for told in [
            admit_over(turn, &saved, receipt, &broken),
            admit_with_base(turn, &first, &base),
        ] {
            let told = told.err().ok_or("an unknown type was accepted")?;
            assert_eq!(
                matches!(told, KernelRefusal::TooLarge(_)),
                too_large,
                "{told:?}"
            );
        }
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(12))]
fn an_installed_set_is_measured_as_it_would_be_written_now(tc: hegel::TestCase) {
    let types = tc.draw(crate::ints(1_usize, 3));
    let other = tc.draw(crate::ints(0_usize, types));
    let number = if tc.draw(gs::booleans()) {
        "\"maxLength\":1e3"
    } else {
        "\"maxLength\":1.000e3"
    };
    let limit = tc.draw(crate::ints(1_usize, 400));
    let outcome = an_installed_text(types, other, number, limit);
    assert!(outcome.is_ok(), "{outcome:?}");
}

#[hegel::test(crate::hegel_cases(24))]
fn the_installed_definitions_are_at_most_ten_mebibytes(tc: hegel::TestCase) {
    let below = tc.draw(crate::ints(0_usize, 4));
    let bytes = TEN_MEBIBYTES.saturating_add(2).saturating_sub(below);
    let changes = ChangeLock::default();
    let told = fits(&changes.whenever_free(), bytes, Room::New);
    assert_eq!(told.is_ok(), bytes <= TEN_MEBIBYTES, "{bytes}");
}
