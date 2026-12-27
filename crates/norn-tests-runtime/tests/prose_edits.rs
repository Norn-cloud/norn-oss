use std::collections::BTreeSet;

use norn_cell::{ClaimOutcome, InstalledDefinitionInput, Model, StoreOptions};
use norn_ir::function::{
    CacheOrigin, ExecutionProvenance, FunctionOutcome, FunctionReceipt, ResourceUse,
    SuccessOutcome, output_manifest_digest,
};
use norn_ir::{ActionRoot, ArtifactEnvelope, ObjectTypeName, RuntimeObject, RuntimeValue};
use norn_kernel::action_commit::v2_exec::{
    SavedInputPolicy, SavedProtection, SavedSources, V2Policy, saved_call_protections,
};
use norn_kernel::connector_function::dispatched_from_command;
use norn_kernel::result_reconciliation::{
    Completion, DispatchedCommand, InvalidReceipt, ReceiptValidator, ResultAuthorizer,
    ResultAuthzRequest, ResultChecks, ResultDenial,
};
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCallRecord, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, CellCommit, CellHost, FactKey,
    FactMutation, FactVersion, FactWrite, LogicalTime, Refusable, Refusal, commit_action,
};
use norn_testkit::finite::check_oracle;
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, from_value, json, to_value};

use super::review_journey::{Cell, ResultOf, call, definitions};

const FIXTURE: &str = include_str!("../../norn-authoring/tests/fixtures/v2/dx/prose.ts");
const RECEIPT_FIXTURE: &str =
    include_str!("../../norn-authoring/tests/fixtures/v2/dx/prose_receipt.ts");
const COMMAND: &str = "/payload/extensions/norn.v2~11.0.0/action/commands/0";
const MANIFEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const EXECUTOR: &str = "pool.writer";
const TICKET: &str = "desk.Ticket";
const PRIVATE: &str = "desk.private";

struct Desk {
    model: Model,
    artifacts: Vec<ArtifactEnvelope>,
    install: InstalledDefinitionInput,
    policy: V2Policy,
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
        actor == "lead" && id == PRIVATE
    }
    fn declassifies_marking(&self, actor: &str, id: &str) -> bool {
        actor == "lead" && id == PRIVATE
    }
}

fn ticket() -> FactKey {
    FactKey::new(TICKET, "t")
}

fn save(cell: &mut Cell, key: FactKey, values: Value) -> ResultOf<()> {
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key,
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: from_value(values)?,
            },
        }],
        ..CellCommit::empty()
    })?;
    Ok(())
}

impl Desk {
    fn new() -> ResultOf<Self> {
        Self::of(FIXTURE)
    }

    fn of(source: &str) -> ResultOf<Self> {
        let (model, artifacts, install) = definitions(source)?;
        let policy = V2Policy::from_artifacts(&artifacts)?;
        Ok(Self {
            model,
            artifacts,
            install,
            policy,
        })
    }

    fn opened(&self, dir: &tempfile::TempDir) -> ResultOf<Cell> {
        let mut cell = Cell::open(
            &dir.path().join("cell.db"),
            self.model.clone(),
            StoreOptions::default(),
            "example/dev",
            |_| RuntimeObject::new(),
        )?;
        cell.install_definitions(self.model.clone(), self.install.clone(), Some(0))?;
        cell.advance_to(LogicalTime::from_millis(100));
        Ok(cell)
    }

    fn holding(&self, dir: &tempfile::TempDir, saved: &str) -> ResultOf<Cell> {
        let mut cell = self.opened(dir)?;
        let values = json!({"code": "a", "note": saved, "memo": saved, "secret": saved});
        save(&mut cell, ticket(), values)?;
        Ok(cell)
    }

    fn edit(
        &self,
        cell: &mut Cell,
        actor: &str,
        field: &str,
        text: &str,
    ) -> ResultOf<Result<ActionCallRecord, Refusal>> {
        let input = json!({"ids": {"record": "t"}, "input": {"text": text}});
        self.act(cell, actor, &format!("desk.ticket.{field}.edit"), input)
    }

    fn act(
        &self,
        cell: &mut Cell,
        actor: &str,
        name: &str,
        input: Value,
    ) -> ResultOf<Result<ActionCallRecord, Refusal>> {
        let artifact = format!("{name}.action");
        let document = self
            .artifacts
            .iter()
            .find(|document| document.artifact_id == artifact)
            .ok_or("no such action")?;
        let action: ActionRoot = document.payload.to_json_value().decode()?;
        let mut request = call(&action, &artifact, actor);
        request.actor = actor.into();
        request.input = from_value(input)?;
        let catalog = self
            .model
            .type_catalog()
            .with_governing_laws(self.model.law_artifacts());
        let done =
            cell.with_definitions_version(1, |cell| commit_action(cell, &catalog, &request, self))?;
        match done {
            Ok(ActionOutcome::Committed { record, .. }) => Ok(Ok(record)),
            Ok(ActionOutcome::Replayed { .. }) => Err("the action was replayed".into()),
            Err(refused) => Ok(Err(refused.refusal())),
        }
    }
}

#[test]
fn a_protected_edit_without_the_release_is_refused_alike_for_any_text() -> ResultOf<()> {
    let desk = Desk::new()?;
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
    let desk = Desk::new()?;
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

fn staffed(boss: bool, [edits, reveals, releases]: [bool; 3]) -> ResultOf<String> {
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
    Ok(format!(
        "{objects}export const floor = Norn.access(desk, {{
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
    let cases = (0_u8..16).map(|bits| [1_u8, 2, 4, 8].map(|bit| bits & bit != 0));
    check_oracle(cases, |[boss, edits, reveals, releases]| -> ResultOf<()> {
        let source = staffed(boss, [edits, reveals, releases])?;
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
    })
}

struct Accepting;

impl ResultAuthorizer for Accepting {
    fn authorize(&self, _: &ResultAuthzRequest<'_>) -> Result<(), ResultDenial> {
        Ok(())
    }
}

impl ReceiptValidator for Accepting {
    fn validate(&self, _: &DispatchedCommand, _: &FunctionReceipt) -> Result<(), InvalidReceipt> {
        Ok(())
    }
}

fn dispatching(artifacts: &[ArtifactEnvelope]) -> ResultOf<Vec<ArtifactEnvelope>> {
    let mut documents = to_value(artifacts)?;
    let binding = json!({
        "manifestDigest": MANIFEST,
        "executionProfile": MANIFEST,
        "receivingAction": "desk.receive",
        "authority": {"kind": "service", "id": "svc.writer"},
        "runBinding": "job",
        "deadlineAfter": "PT1H",
        "pinBindings": ["job"],
    });
    documents
        .as_array_mut()
        .into_iter()
        .flatten()
        .find_map(|document| document.pointer_mut(COMMAND))
        .and_then(Value::as_object_mut)
        .ok_or("no dispatched command")?
        .insert("functionBinding".to_owned(), binding);
    Ok(from_value(documents)?)
}

fn written(sent: &DispatchedCommand, body: &str) -> ResultOf<FunctionReceipt> {
    let summary = RuntimeObject::from([("body".to_owned(), RuntimeValue::from(body))]);
    let invocation = &sent.invocation;
    Ok(FunctionReceipt {
        command_id: invocation.command_id.clone(),
        run: invocation.run.clone(),
        attempt: 1,
        dispatch: sent.dispatch.clone(),
        manifest: invocation.manifest.clone(),
        execution_profile: sent.execution_profile.clone(),
        input_identity: sent.input_identity.clone(),
        dependency_token: sent.dependency_token.clone(),
        outcome: FunctionOutcome::Success(SuccessOutcome {
            output_manifest: output_manifest_digest(&[], &summary)?,
            outputs: Vec::new(),
            summary,
        }),
        provenance: ExecutionProvenance {
            executor: EXECUTOR.to_owned(),
            placement: "pool.writer/1".to_owned(),
            runtime: invocation.manifest.clone(),
        },
        resources: ResourceUse {
            cpu_millis: 1,
            wall_millis: 1,
            peak_memory_bytes: 0,
            output_bytes: 0,
            fuel: None,
        },
        cache: CacheOrigin::Miss {},
    })
}

#[test]
fn a_receipt_fills_required_text_on_a_new_record() -> ResultOf<()> {
    let mut desk = Desk::of(RECEIPT_FIXTURE)?;
    desk.artifacts = dispatching(&desk.artifacts)?;
    desk.policy = V2Policy::from_artifacts(&desk.artifacts)?;
    let texts = ["Dear all,\n\n  two  gaps. ", "\u{634}\u{643}"];
    check_oracle(texts, |text| -> ResultOf<()> {
        let dir = tempfile::tempdir()?;
        let mut cell = desk.opened(&dir)?;
        cell.set_result_authorizer(Some(Box::new(Accepting)));
        let job = json!({"code": "a", "stage": "new"});
        save(&mut cell, FactKey::new("desk.Job", "j"), job)?;
        let input = json!({"ids": {"job": "j"}, "input": {}});
        let asked = desk.act(&mut cell, "clerk", "desk.request", input)?;
        assert!(asked.is_ok(), "{asked:?}");
        let ClaimOutcome::Fresh(command) = cell.claim_perform()? else {
            return Err("the request dispatched no command".into());
        };
        let (sent, _) = dispatched_from_command(&command)?.ok_or("not bound")?;
        let receipt = written(&sent, text)?;
        let performed = cell.complete_perform(&command, from_value(to_value(&receipt)?)?)?;
        assert!(performed.is_some());
        let completion = Completion {
            receipt: &receipt,
            command: &command.id,
            generation: command.generation,
            authenticated_executor: Some(EXECUTOR),
        };
        let checks = ResultChecks {
            authorizer: &Accepting,
            validator: &Accepting,
        };
        let digest = cell.retain_function_receipt(&sent, &completion, &checks)?;
        let digest = digest.as_str();
        let input = json!({"ids": {"letter": "j"}, "input": {"code": "b", "receipt": digest}});
        let received = desk.act(&mut cell, "clerk", "desk.receive", input)?;
        assert!(received.is_ok(), "{received:?}");
        let letter = cell.load(&FactKey::new("desk.Letter", "j"))?.values;
        let letter = letter.ok_or("no letter")?;
        for (field, value) in [("body", text), ("note", ""), ("digest", digest)] {
            assert_eq!(
                letter.get(field),
                Some(&RuntimeValue::from(value)),
                "{field}"
            );
        }
        Ok(())
    })
}
