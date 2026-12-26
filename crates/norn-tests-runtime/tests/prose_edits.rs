use std::collections::BTreeSet;

use norn_cell::{InstalledDefinitionInput, Model, StoreOptions};
use norn_ir::access::{
    AccessCondition, AccessRule, decode_policy_declassify_rules, decode_policy_reveal_rules,
};
use norn_ir::{
    ActionRoot, ArtifactEnvelope, ArtifactKind, ObjectTypeName, RuntimeObject, RuntimeValue,
};
use norn_kernel::action_commit::v2_exec::{
    SavedInputPolicy, SavedProtection, SavedSources, V2Policy, saved_call_protections,
};
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCallRecord, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, CellCommit, CellHost, FactKey,
    FactMutation, FactVersion, FactWrite, LogicalTime, Refusable, Refusal, commit_action,
};
use norn_testkit::finite::check_oracle;
use norn_testkit::hegel::generators as gs;
use serde_json::{from_value, json};

use super::review_journey::{Cell, ResultOf, call, definitions};

const FIXTURE: &str = include_str!("../../norn-authoring/tests/fixtures/v2/dx/prose.ts");
const TICKET: &str = "desk.Ticket";

struct Desk {
    model: Model,
    artifacts: Vec<ArtifactEnvelope>,
    install: InstalledDefinitionInput,
    policy: V2Policy,
    reveals: Vec<AccessRule>,
    releases: Vec<AccessRule>,
}

fn holds(rules: &[AccessRule], role: &str, marking: &str) -> bool {
    rules.iter().any(|rule| {
        let (mut staffed, mut covered) = (false, false);
        for condition in &rule.all_of {
            if let AccessCondition::Role(held) = condition {
                staffed |= held.any_of.iter().any(|one| one == role);
            }
            if let AccessCondition::Marking(held) = condition {
                covered |= held.any_of.iter().any(|one| one.as_str() == marking);
            }
        }
        staffed && covered
    })
}

impl ActionAuthorizer for Desk {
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
    fn reveals_marking(&self, actor: &str, id: &str) -> bool {
        holds(&self.reveals, actor, id)
    }
    fn declassifies_marking(&self, actor: &str, id: &str) -> bool {
        holds(&self.releases, actor, id)
    }
}

fn ticket() -> FactKey {
    FactKey::new(TICKET, "t")
}

impl Desk {
    fn new(source: &str) -> ResultOf<Self> {
        let (model, artifacts, install) = definitions(source)?;
        let policy = V2Policy::from_artifacts(&artifacts)?;
        let (mut reveals, mut releases) = (Vec::new(), Vec::new());
        for artifact in &artifacts {
            if artifact.kind() == ArtifactKind::Policy {
                reveals.extend(decode_policy_reveal_rules(artifact)?);
                releases.extend(decode_policy_declassify_rules(artifact)?);
            }
        }
        Ok(Self {
            model,
            artifacts,
            install,
            policy,
            reveals,
            releases,
        })
    }

    fn holding(&self, dir: &tempfile::TempDir, saved: &str) -> ResultOf<Cell> {
        let mut cell = Cell::open(
            &dir.path().join("cell.db"),
            self.model.clone(),
            StoreOptions::default(),
            "example/dev",
            |_| RuntimeObject::new(),
        )?;
        cell.install_definitions(self.model.clone(), self.install.clone(), Some(0))?;
        cell.advance_to(LogicalTime::from_millis(100));
        let values = json!({"code": "a", "note": saved, "memo": saved, "secret": saved});
        cell.commit(CellCommit {
            writes: vec![FactWrite {
                key: ticket(),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put {
                    values: from_value(values)?,
                },
            }],
            ..CellCommit::empty()
        })?;
        Ok(cell)
    }

    fn edit(
        &self,
        cell: &mut Cell,
        actor: &str,
        field: &str,
        text: &str,
    ) -> ResultOf<Result<ActionCallRecord, Refusal>> {
        let artifact = format!("desk.ticket.{field}.edit.action");
        let document = self
            .artifacts
            .iter()
            .find(|document| document.artifact_id == artifact)
            .ok_or("no edit action")?;
        let action: ActionRoot = document.payload.to_json_value().decode()?;
        let mut request = call(&action, &artifact, actor);
        request.actor = actor.into();
        request.input = from_value(json!({"ids": {"record": "t"}, "input": {"text": text}}))?;
        let catalog = self
            .model
            .type_catalog()
            .with_governing_laws(self.model.law_artifacts());
        let done =
            cell.with_definitions_version(1, |cell| commit_action(cell, &catalog, &request, self))?;
        match done {
            Ok(ActionOutcome::Committed { record, .. }) => Ok(Ok(record)),
            Ok(ActionOutcome::Replayed { .. }) => Err("the edit was replayed".into()),
            Err(refused) => Ok(Err(refused.refusal())),
        }
    }
}

#[test]
fn a_protected_edit_without_the_release_is_refused_alike_for_any_text() -> ResultOf<()> {
    let desk = Desk::new(FIXTURE)?;
    norn_testkit::assert_hegel(24, |tc| {
        let saved = tc.draw(gs::from_regex("[a-z]{0,12}").fullmatch(true));
        let added = tc.draw(gs::from_regex("[a-z]{1,12}").fullmatch(true));
        let changed = format!("{saved}{added}");
        let run = || -> ResultOf<()> {
            let dir = tempfile::tempdir()?;
            let mut cell = desk.holding(&dir, &saved)?;
            let before = cell.load(&ticket())?;
            let head = cell.owner().read().head_commit_seq()?;
            let same = desk.edit(&mut cell, "clerk", "secret", &saved)?;
            let other = desk.edit(&mut cell, "clerk", "secret", &changed)?;
            assert_eq!(same, other);
            let code = same.err().map(|refusal| refusal.code);
            assert_eq!(code.as_deref(), Some("ifc.v2.uncleared"));
            assert_eq!(cell.load(&ticket())?, before);
            assert_eq!(cell.owner().read().head_commit_seq()?, head);
            let unchanged = desk.edit(&mut cell, "lead", "secret", &saved)?;
            let code = unchanged.err().map(|refusal| refusal.code);
            assert_eq!(code.as_deref(), Some("desk.prose_unchanged"));
            let edited = desk.edit(&mut cell, "lead", "secret", &changed)?;
            assert!(edited.is_ok(), "{edited:?}");
            let after = cell.load(&ticket())?;
            let secret = after.values.as_ref().and_then(|row| row.get("secret"));
            assert_eq!(secret, Some(&RuntimeValue::from(changed.as_str())));
            Ok(())
        };
        let ran = run().map_err(|error| error.to_string());
        assert_eq!(ran, Ok(()), "{saved:?} {changed:?}");
    });
    Ok(())
}

#[test]
fn a_saved_edit_carries_only_the_marks_of_the_field_it_writes() -> ResultOf<()> {
    let desk = Desk::new(FIXTURE)?;
    let policy = SavedInputPolicy::from_artifacts(&desk.artifacts)?;
    check_oracle(["note", "memo", "secret"], |field| -> ResultOf<()> {
        let dir = tempfile::tempdir()?;
        let mut cell = desk.holding(&dir, "a")?;
        let record = desk
            .edit(&mut cell, "lead", field, "b")?
            .map_err(|refusal| refusal.message)?;
        let flow = policy.flow(&format!("desk.ticket.{field}.edit"));
        let expected = SavedProtection::Inherited(SavedSources {
            rows: BTreeSet::from([ticket()]),
            fields: BTreeSet::from([(ObjectTypeName(TICKET.to_owned()), field.to_owned())]),
            types: BTreeSet::new(),
        });
        let found = saved_call_protections(&record, flow);
        assert_eq!(found.get("input"), Some(&expected), "{field}");
        Ok(())
    })
}

fn staffed(boss: bool, [edits, reveals, releases]: [bool; 3], annexed: bool) -> ResultOf<String> {
    let (objects, _) = FIXTURE
        .split_once("export const floor")
        .ok_or("the fixture has no policy")?;
    let all = if boss { ", Norn.edits(Ticket)" } else { "" };
    let own = if edits {
        ", Norn.edits(Ticket, \"secret\")"
    } else {
        ""
    };
    let holders = |clerk: bool| {
        let more = if clerk {
            ", clerk: [\"desk.private\"]"
        } else {
            ""
        };
        format!("{{ boss: [\"desk.private\"]{more} }}")
    };
    let (reveal, declassify) = (holders(reveals), holders(releases));
    let annex = r#"export const annex = Norn.access(desk, {
  id: "annex",
  reveal: { clerk: ["desk.private"] },
  declassify: { clerk: ["desk.private"] },
})
"#;
    let annex = if annexed { annex } else { "" };
    Ok(format!(
        "{objects}{annex}export const floor = Norn.access(desk, {{
  id: \"floor\",
  grants: {{ boss: [open{all}], clerk: [open{own}] }},
  reveal: {reveal},
  declassify: {declassify},
}})
"
    ))
}

#[test]
fn a_role_that_cannot_finish_a_protected_edit_is_reported() -> ResultOf<()> {
    let cases = (0_u8..32).map(|bits| [1_u8, 2, 4, 8, 16].map(|bit| bits & bit != 0));
    check_oracle(
        cases,
        |[boss, edits, reveals, releases, annexed]| -> ResultOf<()> {
            let source = staffed(boss, [edits, reveals, releases], annexed)?;
            let (_, artifacts, _) = definitions(&source)?;
            let findings: Vec<String> = norn_checker::v2_ext::check(&artifacts, &[])
                .into_iter()
                .filter(|finding| finding.code.as_str() == "v2.prose.no_editor")
                .map(|finding| finding.message)
                .collect();
            let about = |field: &str| {
                let subject = format!("{TICKET}.{field}:");
                findings
                    .iter()
                    .find(|message| message.starts_with(&subject))
            };
            for field in ["note", "memo"] {
                assert_eq!(about(field).is_some(), !boss, "{source}");
            }
            let names_clerk = about("secret").map(|message| message.contains("clerk"));
            let expected = if edits {
                (!(reveals && releases)).then_some(true)
            } else {
                (!boss).then_some(false)
            };
            assert_eq!(names_clerk, expected, "{source}");
            Ok(())
        },
    )
}

#[test]
fn a_compiled_role_policy_decides_who_finishes_a_protected_edit() -> ResultOf<()> {
    let cases = [[false, false], [true, false], [true, true]];
    check_oracle(cases, |[reveals, releases]| -> ResultOf<()> {
        let desk = Desk::new(&staffed(true, [true, reveals, releases], false)?)?;
        for (role, finishes) in [("boss", true), ("clerk", releases), ("stranger", false)] {
            let dir = tempfile::tempdir()?;
            let mut cell = desk.holding(&dir, "a")?;
            let before = cell.load(&ticket())?;
            let edited = desk.edit(&mut cell, role, "secret", "b")?;
            let code = edited.err().map(|refusal| refusal.code);
            if finishes {
                assert_eq!(code, None, "{role}");
                let after = cell.load(&ticket())?;
                let secret = after.values.as_ref().and_then(|row| row.get("secret"));
                assert_eq!(secret, Some(&RuntimeValue::from("b")), "{role}");
            } else {
                assert_eq!(code.as_deref(), Some("ifc.v2.uncleared"), "{role}");
                assert_eq!(cell.load(&ticket())?, before, "{role}");
            }
        }
        Ok(())
    })
}
