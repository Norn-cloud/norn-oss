use std::collections::BTreeMap;
use std::error::Error;

use norn_authoring::{EnvelopeOptions, v2};
use norn_cell::{
    InstalledDefinitionInput, MAIN_WORLD, Model, SqliteCell, StoreOptions,
    function_command_record_type, kernel_record_types_recording_claim_deltas,
};
use norn_ir::{ActionRoot, ArtifactEnvelope, RuntimeObject, RuntimeValue, provenance::FactRef};
use norn_kernel::action_commit::v2_exec::{
    V2Policy,
    review::{Accepted, Finding, Stopped, accept_stored, propose_stored},
};
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionReadAuthzRequest,
    ActionReadTypeAuthzRequest, CellCommit, CellHost, DecisionTurn, FactEvent, FactKey,
    FactMutation, FactVersion, FactWrite, LogicalTime, World, action_commit::preflight_action,
    commit_action,
};
use serde_json::{Value, from_value, json};

pub(super) type Cell = SqliteCell<FactEvent, RuntimeObject, RuntimeObject>;
pub(super) type ResultOf<T> = Result<T, Box<dyn Error>>;
pub(super) struct Reviewer(pub(super) V2Policy);

impl ActionAuthorizer for Reviewer {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(&self.0)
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
        actor == "reviewer" && id == "sample.restricted"
    }
    fn declassifies_marking(&self, actor: &str, id: &str) -> bool {
        actor == "reviewer" && id == "sample.count"
    }
}

pub(super) type Installable = (Model, Vec<ArtifactEnvelope>, InstalledDefinitionInput);

pub(super) fn definitions(source: &str) -> ResultOf<Installable> {
    installable(documents(source)?)
}

pub(super) fn documents(source: &str) -> ResultOf<Vec<Value>> {
    let v2::Outcome::Ok(output) = v2::compile_source("/review.ts", source, &v2::Options::default())
        .map_err(|e| format!("{e:?}"))?
    else {
        return Err("review fixture rejected".into());
    };
    Ok(v2::envelopes(&output, &EnvelopeOptions::default())?)
}

pub(super) fn installable(mut docs: Vec<Value>) -> ResultOf<Installable> {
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
    let model = Model::from_definitions_with_interfaces(&objects, &[], &interfaces)?
        .with_governing_laws(&artifacts)?;
    let input = InstalledDefinitionInput {
        canonical_set: String::from_utf8(RuntimeValue::from_json(json!(docs))?.canonical_json()?)?,
        registry: vec![],
        receipt_sha256: "review-fixture".into(),
        admission_receipt: None,
        readmission: None,
        diff: json!({}),
        installed_at: 1,
        layout: None,
    };
    Ok((model, artifacts, input))
}

pub(super) fn action(artifacts: &[ArtifactEnvelope], name: &str) -> ResultOf<ActionRoot> {
    let doc = artifacts
        .iter()
        .find(|doc| doc.artifact_id == format!("sample.{name}.action"))
        .ok_or("missing action")?;
    Ok(doc.payload.to_json_value().decode()?)
}

pub(super) fn call<'a>(action: &'a ActionRoot, artifact: &'a str, key: &str) -> ActionCall<'a> {
    ActionCall {
        action,
        action_artifact_id: artifact,
        action_version: "1.0.0",
        actor: "reviewer".into(),
        scope: BTreeMap::from([
            ("orgId".into(), "example".into()),
            ("environmentId".into(), "dev".into()),
        ]),
        approved_intent: None,
        input: RuntimeObject::new(),
        object_type: None,
        trace: None,
        idempotency_key: key.into(),
        turn: DecisionTurn {
            id: format!("{}/{key}", action.action_id),
            now: LogicalTime::from_millis(100),
            world: World::Main,
            consumes: None,
        },
        seen: norn_kernel::SeenRecords::NotGiven,
    }
}

pub(super) const RECORDED: &str = "keyed";

pub(super) const fn accepted(content: &str) -> Accepted<'_> {
    Accepted {
        content,
        recorded_as: RECORDED,
    }
}

pub(super) fn claim(id: &str, predicate: &str, value: &Value) -> Value {
    json!({"subjectType":"sample.Scan","subjectId":"scan","claimId":id,"predicate":predicate,"value":value,
        "sourceRef":{"system":"scanner","record":"page-1"},"confidenceBps":7800,"evidenceDigest":"page",
        "occurredOn":"2026-03-01T10:00:00Z","recordedAt":"2026-03-01T10:02:00Z"})
}

#[test]
fn compiled_review_survives_correction_commit_and_reopen() -> ResultOf<()> {
    let (model, artifacts, install) = definitions(include_str!(
        "../../norn-authoring/tests/fixtures/v2/dx/review.ts"
    ))?;
    let auth = Reviewer(V2Policy::from_artifacts(&artifacts)?);
    let catalog = model
        .type_catalog()
        .with_governing_laws(model.law_artifacts());
    let dir = tempfile::tempdir()?;
    let open = || {
        Cell::open(
            &dir.path().join("cell.db"),
            model.clone(),
            StoreOptions::default(),
            "example/dev",
            |_| RuntimeObject::new(),
        )
    };
    let mut cell = open()?;
    cell.install_definitions(model.clone(), install, Some(0))?;
    cell.advance_to(LogicalTime::from_millis(100));
    let key = FactKey::new("sample.Payment", "p");
    let values: RuntimeObject = from_value(json!({"available":72000,"allocated":0}))?;
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: key.clone(),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put { values },
        }],
        ..CellCommit::empty()
    })?;
    let scan = claim("amount", "amount_minor", &json!(7_200_000));
    let reference = claim("ref", "reference", &json!("p"));
    let graph = json!({"claims":[scan,reference]});
    let submit = |cell: &mut Cell, name: &str, id: &str, graph: Value| -> ResultOf<()> {
        let spec = action(&artifacts, name)?;
        let artifact = format!("sample.{name}.action");
        let mut request = call(&spec, &artifact, id);
        request.input =
            from_value(json!({"ids":{"scan":"scan"},"input":{"graph":graph.to_string()}}))?;
        cell.with_definitions_version(1, |cell| commit_action(cell, &catalog, &request, &auth))??;
        Ok(())
    };
    assert!(submit(&mut cell, "land", "invalid", json!({"claims":"invalid"})).is_err());
    submit(&mut cell, "land", "first", graph)?;
    let reader = cell.owner().read();
    assert!(reader.object(MAIN_WORLD, "sample.Scan", "scan")?.is_some());
    assert!(
        reader
            .authoritative_object(MAIN_WORLD, "sample.Scan", "scan")?
            .is_none()
    );
    let spec = action(&artifacts, "allocate")?;
    let template = call(&spec, "sample.allocate.action", "review");
    let mut pin = FactRef::new("sample.Scan", "scan", 1);
    let before = cell.load(&key)?;
    let rejected = propose_stored(&mut cell, &catalog, &template, &auth, &pin)
        .map_err(|e| format!("{e:?}"))?;
    assert!(matches!(
        rejected.finding,
        Some(Finding::Contradiction { .. })
    ));
    assert!(rejected.acceptance.is_none());
    assert_eq!(before, cell.load(&key)?);
    let corrected = claim("fixed", "amount_minor", &json!(72000));
    assert!(
        submit(
            &mut cell,
            "correct",
            "erase",
            json!({"claims":[reference,corrected]})
        )
        .is_err()
    );
    submit(
        &mut cell,
        "correct",
        "append",
        json!({"claims":[reference,scan,corrected],
        "edges":[{"fromClaimId":"fixed","toClaimId":"amount","kind":"supersedes"}]}),
    )?;
    assert!(matches!(
        propose_stored(&mut cell, &catalog, &template, &auth, &pin),
        Err(Stopped::Found(Finding::StaleEvidence))
    ));
    pin.version = 2;
    let proposal = propose_stored(&mut cell, &catalog, &template, &auth, &pin)
        .map_err(|e| format!("{e:?}"))?;
    let token = proposal.acceptance.ok_or("no acceptance")?;
    let mut direct = template.clone();
    direct.input = proposal.input;
    assert!(preflight_action(&mut cell, &catalog, &direct, &auth).is_err());
    assert!(commit_action(&mut cell, &catalog, &direct, &auth).is_err());
    assert!(matches!(
        accept_stored(
            &mut cell,
            &catalog,
            &template,
            &auth,
            &pin,
            accepted("wrong")
        ),
        Err(Stopped::Found(Finding::StaleEvidence))
    ));
    assert_eq!(before, cell.load(&key)?);
    cell.with_definitions_version(1, |cell| {
        accept_stored(cell, &catalog, &template, &auth, &pin, accepted(&token))
    })?
    .map_err(|e| format!("{e:?}"))?;
    drop(cell);
    let mut reopened = open()?;
    let after = reopened.load(&key)?;
    assert_eq!(after.version, FactVersion(2));
    assert_eq!(
        after.values.as_ref().and_then(|row| row.get("allocated")),
        Some(&RuntimeValue::from(72000_i64))
    );
    assert!(matches!(
        accept_stored(
            &mut reopened,
            &catalog,
            &template,
            &auth,
            &pin,
            accepted(&token)
        ),
        Err(Stopped::Found(Finding::Replay))
    ));
    let replay = propose_stored(&mut reopened, &catalog, &template, &auth, &pin)
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(
        replay.replay_binding().map(|(_, digest)| digest),
        Some(RECORDED)
    );
    reopened.advance_to(LogicalTime::from_millis(100));
    submit(
        &mut reopened,
        "correct",
        "later",
        json!({
            "claims":[reference,scan,corrected,claim("note","extra",&json!(true))],
            "edges":[{"fromClaimId":"fixed","toClaimId":"amount","kind":"supersedes"}]
        }),
    )?;
    pin.version = 3;
    let revised = propose_stored(&mut reopened, &catalog, &template, &auth, &pin)
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(
        revised.replay_binding().map(|(_, digest)| digest),
        Some(RECORDED)
    );
    assert!(matches!(
        accept_stored(
            &mut reopened,
            &catalog,
            &template,
            &auth,
            &pin,
            accepted(&token)
        ),
        Err(Stopped::Found(Finding::Replay))
    ));
    assert_eq!(after, reopened.load(&key)?);
    Ok(())
}
