//! Single-currency clearing admission and receipt-backed USD settlement.
#![cfg(feature = "native")]
use super::governed_create::{Outcome, action_request, commit};
use super::receipt_consume::{function_receipt, perform};
use crate::hegel_support::{TestCase, assert_hegel, draw};
use norn_cell::function_receipt::{FUNCTION_COMMAND_TYPE, ReceiptIntakeError};
use norn_cell::{CellError, MAIN_WORLD, Model, SqliteCell, StoreOptions};
use norn_checker::law_honesty::{LawEnforcementStatus, classify_law_honesty};
use norn_checker::red_team::analyze_red_team;
use norn_checker::{EntityArtifactSetContext, ReceiptSources, check_artifact_set_with_receipt};
use norn_ir::function::{
    Digest, FailureOutcome, FunctionOutcome, FunctionReceipt, SuccessOutcome,
    output_manifest_digest,
};
use norn_ir::quantity_ledger::{
    LedgerPackIr, LedgerParameterValue, QUANTITY_CELL_VERSION, QuantityOperation, QuantityRequest,
    QuantityResolution,
};
use norn_ir::{
    ActionRoot, ActionRuleRef, ArtifactEnvelope, DiagnosticSeverity, ResourceLimitProfile,
    RuntimeValue,
};
use norn_kernel::authz::{
    AccessRequest, ActorKind, AuthzSchema, Binding, CapabilityGrant, Pdp, PdpDecision,
    ResourceInput, ScopeKey, UnboundProfile, VerifiedPrincipal, compile_all_projected,
};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::pack_mbt_support::cedar_projection::{
    project_cedar_schema_with_catalog, project_host_access_schema,
};
use norn_kernel::quantity::{QuantityError, QuantityKey};
use norn_kernel::result_reconciliation::{
    Completion, DispatchedCommand, InvalidReceipt, ReceiptValidator, ResultAuthorizer,
    ResultAuthzRequest, ResultChecks, ResultDenial,
};
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionDenial, ActionOutcome, ActionReadAuthzRequest,
    ActionReadTypeAuthzRequest, ActionRefusal, CellCommit, CellHost as _, Command, DecisionRefusal,
    FactEvent, FactKey, FactMutation, FactVersion, FactWrite, Generation, LogicalTime,
    TransitionGuard,
};
use serde::de::DeserializeOwned;
use serde_json::{Value as Json, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;
const ORG: &str = "org_clear";
const SCOPE: &str = "org_clear/dev";
const ENV: &str = "dev";
const READ: &str = "norn.read";
const PAYMENT: &str = "clearing.PaymentInstruction";
const HOLD: &str = "clearing.LiquidityHold";
const ENTRY: &str = "clearing.ClearingEntry";
const LEDGER: &str = "clearing_usd";
const EXECUTOR: &str = "pool.aml-screening";
const AUTHORITY: &str = "svc.aml-screening";
const T0: u64 = 1_793_702_400_000;
const TTL: u64 = 300_000;
const MAKER: &str = "maker_1";
const CHECKER: &str = "checker_1";
const DUAL: &str = "maker_checker";
const OP: &str = "op_1";
const ROLES: [(&str, &[&str]); 4] = [
    (MAKER, &["maker"]),
    (CHECKER, &["checker"]),
    (DUAL, &["maker", "checker"]),
    (OP, &["clearing_operator"]),
];

fn decode<T: DeserializeOwned>(input: Json) -> T {
    serde_json::from_value(input).expect("fixture JSON")
}

fn scope(org: &str, environment: Option<String>) -> ScopeKey {
    ScopeKey {
        org: org.into(),
        environment,
        tenant: None,
        workspace: None,
        business_unit: None,
    }
}

struct Pack {
    raw: Vec<RuntimeValue>,
    envelopes: Vec<ArtifactEnvelope>,
    model: Model,
    actions: BTreeMap<String, ActionRoot>,
    guards: Vec<TransitionGuard>,
    pdp: Pdp,
}

impl Pack {
    fn load() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let read = |path| {
            serde_json::from_str::<Json>(&fs::read_to_string(path).expect("artifact"))
                .expect("artifact JSON")
        };
        let base = [
            "std.value_types.entity.json",
            "core.value_types.entity.json",
        ]
        .map(|file| read(root.join("registry/core/artifacts").join(file)))
        .into_iter()
        .chain(
            [
                "Agent",
                "Resource",
                "Commitment",
                "Hold",
                "EconomicEvent",
                "LedgerEffect",
            ]
            .map(|name| {
                read(root.join(format!(
                    "registry/packs/rea/artifacts/core.{name}.interface.json"
                )))
            }),
        )
        .collect::<Vec<_>>();
        let mut paths =
            fs::read_dir(root.join("fixtures/packs/single-currency-clearing/artifacts"))
                .expect("pack directory")
                .map(|entry| entry.expect("artifact path").path())
                .collect::<Vec<_>>();
        paths.sort();
        let docs = paths.into_iter().map(read).collect::<Vec<_>>();
        let envelopes = docs
            .iter()
            .cloned()
            .map(decode::<ArtifactEnvelope>)
            .collect::<Vec<_>>();
        let catalog = base
            .iter()
            .chain(&docs)
            .cloned()
            .map(decode)
            .collect::<Vec<_>>();
        let pack = norn_testkit::pack_mbt::AdmittedPack::from_envelopes("USD clearing", &catalog)
            .expect("pack definitions");
        let actions = pack
            .actions
            .into_iter()
            .map(|action| action.root)
            .collect::<Vec<_>>();
        let objects = &pack.object_types;
        let projection = project_cedar_schema_with_catalog(objects, &[], &[], &actions);
        let host = project_host_access_schema(objects);
        let schema =
            AuthzSchema::from_projected_cedarschema_fragments(&[&projection.schema, &host])
                .expect("Cedar schema");
        let policy = compile_all_projected(&schema, &pack.access_policies, &projection)
            .expect("Cedar policy");
        let caps = actions
            .iter()
            .map(|action| action.action_id.clone())
            .chain([READ.into()])
            .collect::<Vec<_>>();
        let grants = ROLES.map(|(actor, _)| CapabilityGrant {
            subject_id: actor.into(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            scope: Some(scope(ORG, Some(ENV.into()))),
            capabilities: caps.clone(),
            binding: None,
        });
        let mut definitions = pack.object_types;
        definitions.extend(norn_cell::kernel_record_types());
        definitions.push(decode(json!({"name":FUNCTION_COMMAND_TYPE,"properties":[{"id":"state","type":{"kind":"json-ext"}}]})));
        let model = Model::from_definitions_with_interfaces(
            &definitions,
            &pack.property_types,
            &pack.interfaces,
        )
        .expect("model")
        .with_governing_laws(&pack.law_envelopes)
        .expect("laws");
        Self {
            raw: base
                .into_iter()
                .chain(docs)
                .map(|doc| RuntimeValue::from_json(doc).expect("value"))
                .collect(),
            envelopes,
            model,
            guards: pack.guards,
            pdp: Pdp::new(policy, &grants).expect("PDP"),
            actions: actions
                .into_iter()
                .map(|action| (action.action_id.clone(), action))
                .collect(),
        }
    }

    fn decide(
        &self,
        actor: &str,
        request_scope: &BTreeMap<String, String>,
        action: &str,
        kind: &str,
        id: &str,
    ) -> bool {
        let Some((_, roles)) = ROLES.iter().find(|(subject, _)| *subject == actor) else {
            return false;
        };
        let principal = VerifiedPrincipal::new(
            actor,
            ActorKind::User,
            None,
            roles.iter().map(|role| (*role).into()).collect(),
            BTreeMap::new(),
        );
        let scope = scope(
            request_scope.get("orgId").map_or("", String::as_str),
            request_scope.get("environmentId").cloned(),
        );
        let resource = ResourceInput {
            object_type: kind.into(),
            id: id.into(),
            scope: scope.clone(),
            attributes: BTreeMap::new(),
        };
        self.pdp.decide(&AccessRequest::new(
            &principal,
            Some(scope),
            action,
            action,
            resource,
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::HostedRead),
        )) == PdpDecision::Allow
    }

    fn run(
        &self,
        cell: &mut Cell,
        action: &ActionRoot,
        (actor, org, key, time): (&str, &str, &str, u64),
        input: Json,
    ) -> Outcome {
        let time = LogicalTime::from_millis(T0.saturating_add(time));
        cell.advance_to(time);
        let catalog = self
            .model
            .type_catalog()
            .with_governing_laws(self.model.law_artifacts())
            .with_transition_guards(&self.guards);
        let id = format!("{}.action", action.action_id);
        let scope = format!("{org}/{ENV}");
        let request = action_request(
            action,
            (&id, "0.1.0"),
            (actor, &scope),
            key,
            time,
            decode(input),
        );
        commit(cell, &catalog, &request, self)
    }

    fn call(
        &self,
        cell: &mut Cell,
        action: &str,
        (actor, key, time): (&str, &str, u64),
        input: Json,
    ) -> Outcome {
        self.run(
            cell,
            &self.actions[&format!("clearing.{action}")],
            (actor, ORG, key, time),
            input,
        )
    }

    fn open(&self, path: &Path, answer: Option<&FunctionReceipt>) -> Cell {
        let answer = answer.map(|receipt| {
            (
                receipt.command_id.clone(),
                decode::<JsonObject>(serde_json::to_value(receipt).expect("receipt JSON")),
            )
        });
        let mut cell = Cell::open(
            path,
            self.model.clone(),
            StoreOptions::default(),
            SCOPE,
            move |cmd: &Command<JsonObject>| {
                let (id, value) = answer.as_ref().expect("receipt answer");
                assert_eq!(cmd.id.0, *id);
                value.clone()
            },
        )
        .expect("SQLite cell");
        cell.set_result_authorizer(Some(Box::new(Screening(true))));
        cell
    }

    fn funded(&self, path: &Path, answer: &FunctionReceipt) -> Cell {
        let mut cell = self.open(path, Some(answer));
        let define = quantity(QuantityOperation::Define {
            account_limit: 64,
            pack: ledger(),
            unrestricted_accounts: vec!["issuance".into()],
        });
        cell.commit_quantity(&define, "define-usd-book")
            .expect("define");
        let mut fund = quantity(QuantityOperation::Post {
            posting_id: "FUND-1".into(),
            template_id: "fund_debtor".into(),
            parameters: amount("1000000"),
        });
        fund.balance_versions = cell
            .owner()
            .read()
            .quantity_balance_versions(MAIN_WORLD, &fund)
            .expect("fund fences");
        cell.commit_quantity(&fund, "fund-debtor-10k")
            .expect("fund");
        let records = [
            (
                "clearing.Participant",
                "BANK_DEBTOR",
                json!({"display_name":"Norn Debtor Bank","kind":"organization","bic":"NORNUS33XXX"}),
            ),
            (
                "clearing.Participant",
                "BANK_CREDITOR",
                json!({"display_name":"Clearing Creditor Bank","kind":"organization","bic":"CLRGUS33XXX"}),
            ),
            (
                "clearing.LiquidityBook",
                "BOOK_USD",
                json!({"resource_code":"USD_CLEARING","quantity":"10000.00",
                "unit":null,"currency":"USD","valuation_method":null}),
            ),
        ];
        cell.commit(CellCommit {
            writes: records
                .into_iter()
                .map(|(kind, id, mut fields)| {
                    fields["id"] = json!(id);
                    FactWrite {
                        key: FactKey::new(kind, id),
                        expected: FactVersion::ABSENT,
                        mutation: FactMutation::Put {
                            values: decode(fields),
                        },
                    }
                })
                .collect(),
            ..CellCommit::empty()
        })
        .expect("seed REA participants and book");
        cell
    }
}

impl ActionAuthorizer for Pack {
    fn authorize(&self, req: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.decide(
            req.actor,
            req.scope,
            &req.action.action_id,
            req.target.object_type.as_str(),
            &req.target.key,
        )
        .then_some(())
        .ok_or_else(|| ActionDenial::Forbidden {
            reason: "cedar clearing policy denied".into(),
        })
    }

    fn authorize_read(&self, req: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.decide(
            req.actor,
            req.scope,
            READ,
            req.target.object_type.as_str(),
            &req.target.key,
        )
        .then_some(())
        .ok_or(ActionDenial::Invisible)
    }

    fn authorize_read_type(
        &self,
        req: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        let kind = req.object_type.as_str();
        self.decide(req.actor, req.scope, READ, kind, kind)
            .then_some(())
            .ok_or(ActionDenial::Invisible)
    }
}

struct Screening(bool);

impl ResultAuthorizer for Screening {
    fn authorize(&self, req: &ResultAuthzRequest<'_>) -> Result<(), ResultDenial> {
        (self.0 && req.authority.id == AUTHORITY)
            .then_some(())
            .ok_or_else(|| ResultDenial {
                reason: "screening authority revoked".into(),
            })
    }
}

impl ReceiptValidator for Screening {
    fn validate(
        &self,
        _: &DispatchedCommand,
        receipt: &FunctionReceipt,
    ) -> Result<(), InvalidReceipt> {
        (receipt.attempt == 1 && matches!(receipt.outcome, FunctionOutcome::Success(_)))
            .then_some(())
            .ok_or_else(|| InvalidReceipt {
                reason: "invalid screening receipt".into(),
            })
    }
}

struct Evidence {
    dispatch: DispatchedCommand,
    receipt: FunctionReceipt,
}
impl Evidence {
    fn new(payment: &str, decision: Option<&str>) -> Self {
        let invocation = decode(json!({
            "tenant":SCOPE,"world":"main","authority":{"id":AUTHORITY,"kind":"service"},
            "commandId":format!("{payment}/screen/g1"),"run":{"id":payment,"generation":1},
            "manifest":format!("sha256:{}", "4a".repeat(32)), "inputs":{"paymentId":payment},"blobs":{},
            "provenanceCommit":1,"dependency":{"facts":[],"predicates":[],"collections":[]},
            "freshness":"relevant_state","destination":null,"deadlineMillis":T0 + TTL * 4,
            "retry":{"maxAttempts":2,"maxCostUnits":100},
            "fencing":{"cancellationGeneration":0,"token":format!("fence-{payment}-1")}
        }));
        let dispatch =
            DispatchedCommand::pin(invocation, Digest(format!("sha256:{}", "7".repeat(64))))
                .expect("dispatch");
        let outcome = if let Some(decision) = decision {
            let summary = decode(json!({"decision":decision}));
            FunctionOutcome::Success(SuccessOutcome {
                output_manifest: output_manifest_digest(&[], &summary).expect("output manifest"),
                outputs: Vec::new(),
                summary,
            })
        } else {
            FunctionOutcome::Failure(FailureOutcome {
                code: "aml.provider_error".into(),
                detail: decode(json!({"message":"upstream sanctions provider error"})),
            })
        };
        let receipt = function_receipt(&dispatch, EXECUTOR, "aml-pool/node-1", (2, 5), outcome);
        Self { dispatch, receipt }
    }

    fn retain(&self, cell: &mut Cell, generation: u64) -> Result<Digest, ReceiptIntakeError> {
        cell.retain_function_receipt(
            &self.dispatch,
            &Completion {
                receipt: &self.receipt,
                command: &self.dispatch.command_id(),
                generation: Generation(generation),
                authenticated_executor: Some(EXECUTOR),
            },
            &ResultChecks {
                authorizer: &Screening(true),
                validator: &Screening(true),
            },
        )
    }

    fn accept(&self, cell: &mut Cell) -> Digest {
        perform(cell, &self.dispatch);
        self.retain(cell, 1).expect("authenticated receipt")
    }
}

fn ledger() -> LedgerPackIr {
    let template = |id, from, to| {
        let legs = [("out", from, "-1"), ("in", to, "1")].map(|(leg, account, coefficient)| json!({
            "legId":leg,"accountId":account,"unitId":"USD","layer":"settlement",
            "amount":{"resultScale":2,"constantUnscaled":"0","constantScale":2,
                "terms":[{"parameterId":"amount","coefficientUnscaled":coefficient,"coefficientScale":0}]}
        }));
        json!({"templateId":id,"legs":legs,"parameters":[{"parameterId":"amount","scale":2,
            "minUnscaled":"1","maxUnscaled":i128::MAX.to_string()}]})
    };
    let accounts = ["issuance", "debtor_usd", "creditor_usd"]
        .map(|account| json!({"accountId":account,"allowedUnitIds":["USD"],"funding":"gross"}));
    decode(json!({
        "irVersion":norn_ir::quantity_ledger::LEDGER_PACK_IR_VERSION,"packId":"clearing.usd.book",
        "ontologyArtifact":{"artifactId":"core.units","artifactVersion":"1.0.0","artifactSha256":"b".repeat(64)},
        "units":[{"unitId":"USD","unitTermId":"currency.usd","quantityKindTermId":"kind.currency","precision":2}],
        "accounts":accounts,
        "layers":[{"layerId":"settlement"}],
        "templates":[template("fund_debtor","issuance","debtor_usd"),template("usd_clearing_debit","debtor_usd","creditor_usd")]
    }))
}

fn amount(minor: &str) -> Vec<LedgerParameterValue> {
    vec![LedgerParameterValue {
        parameter_id: "amount".into(),
        scale: 2,
        unscaled: minor.into(),
    }]
}

fn quantity(operation: QuantityOperation) -> QuantityRequest {
    QuantityRequest {
        version: QUANTITY_CELL_VERSION.into(),
        ledger_id: LEDGER.into(),
        balance_versions: Vec::new(),
        operation,
    }
}

fn versions(cell: &Cell, operation: QuantityOperation) -> Json {
    serde_json::to_value(
        cell.owner()
            .read()
            .quantity_balance_versions(MAIN_WORLD, &quantity(operation))
            .expect("balance fences"),
    )
    .expect("encode fences")
}

fn balances(cell: &Cell) -> [i128; 2] {
    ["debtor_usd", "creditor_usd"].map(|account| {
        cell.owner()
            .read()
            .quantity_balance(
                MAIN_WORLD,
                LEDGER,
                &QuantityKey {
                    account: account.into(),
                    unit: "USD".into(),
                    layer: "settlement".into(),
                },
            )
            .expect("balance")
            .posted
            .parse()
            .expect("minor units")
    })
}

fn values(cell: &Cell, kind: &str, id: &str) -> JsonObject {
    cell.load(&FactKey::new(kind, id))
        .expect("load")
        .values
        .expect("values")
}

fn refused(cell: &mut Cell, run: impl FnOnce(&mut Cell) -> Outcome) -> ActionRefusal<CellError> {
    let before = cell.owner().read().dump().expect("before");
    let err = run(cell).expect_err("refusal");
    assert_eq!(cell.owner().read().dump().expect("after"), before);
    *err
}

struct Payment<'a> {
    id: &'a str,
    hold: &'a str,
    decimal: &'a str,
    minor: &'a str,
}

impl Payment<'_> {
    fn input(&self) -> Json {
        json!({"id":self.id,"message_profile":"pacs.008.001.10","msg_id":format!("PACS008-{}",self.id),
            "end_to_end_id":format!("E2E-{}",self.id),"debtor_bic":"NORNUS33XXX","creditor_bic":"CLRGUS33XXX",
            "provider_id":"BANK_DEBTOR","receiver_id":"BANK_CREDITOR","resource_id":"BOOK_USD",
            "action":"transfer_ownership","occurred_at":"2026-11-28T05:00:00Z",
            "quantity":self.decimal,"amount_minor":self.minor,"unit":null,"currency":"USD"})
    }

    fn reserve(&self, cell: &Cell, hold: &str, minor: &str) -> Json {
        let fences = versions(
            cell,
            QuantityOperation::Reserve {
                reservation_id: hold.into(),
                template_id: "usd_clearing_debit".into(),
                parameters: amount(minor),
                expires_at: T0 + 2_000 + TTL,
            },
        );
        json!({"id":self.id,"reservation_id":hold,"amount_minor":minor,"balance_versions":fences})
    }

    fn settlement_versions(&self, cell: &Cell, post: &str) -> Json {
        versions(
            cell,
            QuantityOperation::PostReservation {
                reservation_id: self.hold.into(),
                posting_id: post.into(),
                resolution: QuantityResolution::All,
            },
        )
    }

    fn settle(&self, digest: &Digest, hold: &str, post: &str, fences: &Json) -> Json {
        json!({"id":self.id,"screening_receipt":digest.0,"reservation_id":hold,"posting_id":post,"balance_versions":fences})
    }

    fn transition(
        &self,
        pack: &Pack,
        cell: &mut Cell,
        step: &str,
        actor: &str,
        time: u64,
        input: Json,
    ) {
        pack.call(
            cell,
            &format!("payment.{step}"),
            (actor, &format!("{step}-{}", self.id), time),
            input,
        )
        .expect("payment transition");
    }

    fn prepare(&self, pack: &Pack, cell: &mut Cell) {
        self.transition(pack, cell, "initiate", MAKER, 0, self.input());
        self.transition(pack, cell, "approve", CHECKER, 1_000, json!({"id":self.id}));
        self.transition(
            pack,
            cell,
            "reserve",
            OP,
            2_000,
            self.reserve(cell, self.hold, self.minor),
        );
    }
}

#[test]
fn clearing_pack_passes_admission_red_team_and_law_honesty() {
    assert_hegel(5, |tc| {
        let offset = draw(&tc, 0usize..1000);
        let mut pack = Pack::load();
        let raw_by = offset.checked_rem(pack.raw.len()).expect("pack");
        pack.raw.rotate_left(raw_by);
        let by = offset.checked_rem(pack.envelopes.len()).expect("artifacts");
        pack.envelopes.rotate_left(by);
        let sources = ReceiptSources::new(&pack.raw, &[]).expect("sources");
        let context = EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &[],
            tenant: None,
        };
        let checked = check_artifact_set_with_receipt(
            &sources,
            &context,
            &ResourceLimitProfile::norn_limits_v1(),
        )
        .expect("admission");
        assert!(
            checked
                .diagnostics
                .iter()
                .all(|d| d.severity != DiagnosticSeverity::Error),
            "{:?}",
            checked.diagnostics
        );
        assert!(checked.receipt.admitted);
        let report = analyze_red_team(&pack.envelopes);
        assert!(report.is_complete(), "{report:#?}");
        assert!(
            report.decode_errors.is_empty()
                && report.evaluation_errors.is_empty()
                && report.scope_confinement.is_empty()
                && report.unauthenticated_settlements.is_empty()
                && report.self_ratifiable_transitions.is_empty(),
            "{report:#?}"
        );
        let honesty = classify_law_honesty(&pack.envelopes);
        assert_eq!(honesty.len(), 3);
        assert!(
            honesty
                .iter()
                .all(|entry| entry.enforcement == LawEnforcementStatus::Enforced)
        );
    });
}

fn record_entry_and_refuse_expiry(
    pack: &Pack,
    cell: &mut Cell,
    payment: &Payment<'_>,
    fences: &Json,
) {
    let entry = |id, currency| json!({"id":id,"event_id":payment.id,"account_code":"CREDITOR_USD","amount":payment.decimal,"currency":currency});
    let err = refused(cell, |cell| {
        pack.call(
            cell,
            "entry.record",
            (OP, "eur-entry", 5_200),
            entry("ENT-BAD-EUR", "EUR"),
        )
    });
    assert!(
        matches!(err, ActionRefusal::Decision(DecisionRefusal::Law { .. })),
        "{err}"
    );
    pack.call(
        cell,
        "entry.record",
        (OP, "usd-entry", 5_300),
        entry("ENT-1", "USD"),
    )
    .expect("record USD entry");
    assert_eq!(
        values(cell, ENTRY, "ENT-1")["currency"].as_str(),
        Some("USD")
    );

    cell.advance_to(LogicalTime::from_millis(T0 + 2_000 + TTL + 1));
    let mut expire = quantity(QuantityOperation::Expire {
        reservation_id: payment.hold.into(),
    });
    let err = cell
        .owner()
        .read()
        .quantity_balance_versions(MAIN_WORLD, &expire)
        .expect_err("terminal hold");
    assert!(
        matches!(err, CellError::Quantity(QuantityError::Terminal)),
        "{err}"
    );
    expire.balance_versions = decode(fences.clone());
    let err = cell
        .commit_quantity(&expire, "expire-captured")
        .expect_err("terminal hold");
    assert!(
        matches!(err, CellError::Quantity(QuantityError::Terminal)),
        "{err}"
    );
    assert_eq!(balances(cell), [750_000, 250_000]);
}

#[test]
fn settlement_binds_the_payment_and_quantity_ledger_across_reopen() {
    assert_hegel(5, |tc| {
        settlement_binds_the_payment_and_quantity_ledger_across_reopen_case(&tc);
    });
}

#[allow(clippy::expect_used, clippy::indexing_slicing, reason = "test helper")]
fn settlement_binds_the_payment_and_quantity_ledger_across_reopen_case(tc: &TestCase) {
    let payment_id = draw(tc, "PMT-[0-9]{4,8}");
    let pack = Pack::load();
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("cell.sqlite");
    let payment = Payment {
        id: payment_id.as_str(),
        hold: "RES-1",
        decimal: "2500.00",
        minor: "250000",
    };
    let evidence = Evidence::new(payment.id, Some("clear"));
    let mut cell = pack.funded(&path, &evidence.receipt);
    payment.transition(&pack, &mut cell, "initiate", MAKER, 0, payment.input());
    payment.transition(
        &pack,
        &mut cell,
        "approve",
        CHECKER,
        1_000,
        json!({"id":payment.id}),
    );
    let wrong = payment.reserve(&cell, "RES-BAD-AMT", "999999");
    let err = refused(&mut cell, |cell| {
        pack.call(cell, "payment.reserve", (OP, "wrong-amount", 1_500), wrong)
    });
    assert!(
        matches!(err, ActionRefusal::PreconditionFailed { .. }),
        "{err}"
    );
    let reserve = payment.reserve(&cell, payment.hold, payment.minor);
    payment.transition(&pack, &mut cell, "reserve", OP, 2_000, reserve);
    pack.call(&mut cell, "hold.record", (OP, "hold", 2_500), json!({
        "id":payment.hold,"payment_id":payment.id,"resource_id":"BOOK_USD","holder_id":"BANK_DEBTOR",
        "quantity":payment.decimal,"unit":null,"currency":"USD","expires_at":"2026-11-28T05:05:02Z"
    })).expect("record REA hold");
    assert_eq!(
        values(&cell, HOLD, payment.hold)["status"].as_str(),
        Some("open")
    );

    let digest = evidence.accept(&mut cell);
    let fences = payment.settlement_versions(&cell, "POST-1");
    let settle = |cell: &mut Cell, hold: &str, key: &str, time| {
        pack.call(
            cell,
            "payment.settle",
            (OP, key, time),
            payment.settle(&digest, hold, "POST-1", &fences),
        )
    };
    let err = refused(&mut cell, |cell| {
        settle(cell, "RES-OTHER", "wrong-hold", 4_500)
    });
    assert!(
        matches!(err, ActionRefusal::PreconditionFailed { .. }),
        "{err}"
    );
    assert!(matches!(
        settle(&mut cell, payment.hold, "settle", 5_000).expect("settle"),
        ActionOutcome::Committed { .. }
    ));
    let stored = values(&cell, PAYMENT, payment.id);
    let result = "status message_profile maker_id screening_decision posting_id"
        .split_whitespace()
        .map(|field| stored[field].as_str().expect(field))
        .collect::<Vec<_>>();
    assert_eq!(
        result,
        ["settled", "pacs.008.001.10", "maker_1", "clear", "POST-1"]
    );
    assert_eq!(stored["screening_digest"].as_str(), Some(digest.0.as_str()));
    assert_eq!(balances(&cell), [750_000, 250_000]);

    record_entry_and_refuse_expiry(&pack, &mut cell, &payment, &fences);
    drop(cell);

    let mut cell = pack.open(&path, None);
    cell.owner()
        .read()
        .verify_ledger()
        .expect("reopened ledger");
    assert!(matches!(
        settle(&mut cell, payment.hold, "settle", 6_000).expect("replay"),
        ActionOutcome::Replayed { .. }
    ));
    assert_eq!(balances(&cell)[0], 750_000);
    cross_payment_receipt_replay_refuses(&pack, &mut cell, &digest);
}

fn cross_payment_receipt_replay_refuses(pack: &Pack, cell: &mut Cell, digest: &Digest) {
    let fresh = Payment {
        id: "PMT-1B",
        hold: "RES-1B",
        decimal: "100.00",
        minor: "10000",
    };
    fresh.prepare(pack, cell);
    let fences = fresh.settlement_versions(cell, "POST-1B");
    let err = refused(cell, |cell| {
        pack.call(
            cell,
            "payment.settle",
            (OP, "cross-payment", 7_000),
            fresh.settle(digest, fresh.hold, "POST-1B", &fences),
        )
    });
    assert_eq!(err.code(), "action.receipt_replayed", "{err}");
    assert_eq!(balances(cell)[0], 750_000);
}

#[test]
fn cedar_roles_scope_independence_and_receipt_authority_are_enforced() {
    assert_hegel(5, |tc| {
        let payment_id = draw(&tc, "PMT-[0-9]{4,8}");
        let pack = Pack::load();
        let dir = tempfile::tempdir().expect("directory");
        let payment = Payment {
            id: payment_id.as_str(),
            hold: "RES-2",
            decimal: "1000.00",
            minor: "100000",
        };
        let evidence = Evidence::new(payment.id, Some("clear"));
        let mut cell = pack.funded(&dir.path().join("auth.sqlite"), &evidence.receipt);
        let initiate = &pack.actions["clearing.payment.initiate"];
        for (actor, org, code) in [
            (CHECKER, ORG, "action.permission_denied"),
            (MAKER, "org_other", "action.target_not_found"),
        ] {
            let trial = Payment {
                id: actor,
                ..payment
            };
            let err = refused(&mut cell, |cell| {
                pack.run(cell, initiate, (actor, org, "role-scope", 0), trial.input())
            });
            assert_eq!(err.code(), code, "{err}");
        }
        payment.transition(&pack, &mut cell, "initiate", DUAL, 0, payment.input());
        for (step, actor, time) in [
            ("approve", DUAL, 500),
            ("approve", MAKER, 600),
            ("reserve", MAKER, 1_500),
        ] {
            let input = if step == "reserve" {
                payment.transition(
                    &pack,
                    &mut cell,
                    "approve",
                    CHECKER,
                    1_000,
                    json!({"id":payment.id}),
                );
                payment.reserve(&cell, payment.hold, payment.minor)
            } else {
                json!({"id":payment.id})
            };
            let err = refused(&mut cell, |cell| {
                pack.call(
                    cell,
                    &format!("payment.{step}"),
                    (actor, "denied", time),
                    input,
                )
            });
            assert_eq!(err.code(), "action.permission_denied", "{err}");
        }
        let reserve = payment.reserve(&cell, payment.hold, payment.minor);
        payment.transition(&pack, &mut cell, "reserve", OP, 2_000, reserve);
        let digest = evidence.accept(&mut cell);
        let action = &pack.actions["clearing.payment.settle"];
        let mut writer = action.clone();
        writer.synchronous_rule = Some(ActionRuleRef {
            artifact_id: "clearing.dummy.rule".into(),
            version: "0.1.0".into(),
        });
        for (action, time, post, code) in [
            (&writer, 3_000, "POST-2-RULE", "action.unsupported_effect"),
            (action, 4_000, "POST-2-REV", "action.receipt_not_accepted"),
        ] {
            if time == 4_000 {
                cell.set_result_authorizer(Some(Box::new(Screening(false))));
            }
            let fences = payment.settlement_versions(&cell, post);
            let err = refused(&mut cell, |cell| {
                pack.run(
                    cell,
                    action,
                    (OP, ORG, post, time),
                    payment.settle(&digest, payment.hold, post, &fences),
                )
            });
            assert_eq!(err.code(), code, "{err}");
        }
        assert_eq!(balances(&cell)[0], 1_000_000);
    });
}

#[test]
fn settlement_refusals_leave_payment_and_balances_untouched() {
    assert_hegel(5, |tc| {
        let payment_id = draw(&tc, "PMT-[0-9]{4,8}");
        let pack = Pack::load();
        for (case, run, decision, time) in [
            ("hit", payment_id.as_str(), "hit", 4_000),
            ("wrong-run", "PMT-OTHER", "clear", 5_000),
            ("stale", payment_id.as_str(), "clear", 6_000),
            ("expired", payment_id.as_str(), "clear", 2_000 + TTL + 1),
        ] {
            let dir = tempfile::tempdir().expect("directory");
            let payment = Payment {
                id: payment_id.as_str(),
                hold: "RES-3",
                decimal: "500.00",
                minor: "50000",
            };
            let evidence = Evidence::new(run, Some(decision));
            let mut cell = pack.funded(&dir.path().join("cell.sqlite"), &evidence.receipt);
            payment.prepare(&pack, &mut cell);
            let digest = evidence.accept(&mut cell);
            let mut fences = payment.settlement_versions(&cell, case);
            if case == "stale" {
                let entries = fences.as_array_mut().expect("fences");
                assert!(entries.len() >= 2);
                entries[0]["version"] = json!(
                    entries[0]["version"]
                        .as_u64()
                        .expect("version")
                        .saturating_add(1)
                );
            }
            let err = refused(&mut cell, |cell| {
                pack.call(
                    cell,
                    "payment.settle",
                    (OP, case, time),
                    payment.settle(&digest, payment.hold, case, &fences),
                )
            });
            assert!(
                match case {
                    "hit" => matches!(err, ActionRefusal::Decision(DecisionRefusal::Law { .. })),
                    "wrong-run" => err.code() == "action.receipt_run_mismatch",
                    "stale" => matches!(
                        err,
                        ActionRefusal::Decision(DecisionRefusal::Host(CellError::Quantity(
                            QuantityError::StaleVersion { .. }
                        )))
                    ),
                    "expired" => matches!(
                        err,
                        ActionRefusal::Decision(DecisionRefusal::Host(CellError::Quantity(
                            QuantityError::Expired
                        )))
                    ),
                    _ => unreachable!(),
                },
                "{case}: {err}"
            );
            assert_eq!(balances(&cell), [1_000_000, 0]);
            assert_eq!(
                values(&cell, PAYMENT, payment.id)["status"].as_str(),
                Some("reserved")
            );
            if case == "expired" {
                let mut expire = quantity(QuantityOperation::Expire {
                    reservation_id: payment.hold.into(),
                });
                expire.balance_versions = cell
                    .owner()
                    .read()
                    .quantity_balance_versions(MAIN_WORLD, &expire)
                    .expect("expiry fences");
                cell.commit_quantity(&expire, "expire")
                    .expect("expired hold releases");
                assert_eq!(balances(&cell), [1_000_000, 0]);
            }
        }
    });
}

#[test]
fn failed_outcomes_and_wrong_delivery_generations_cannot_be_retained() {
    assert_hegel(5, |tc| {
        let payment_id = draw(&tc, "PMT-[0-9]{4,8}");
        let pack = Pack::load();
        for (decision, generation) in [(None, 1), (Some("clear"), 2)] {
            let dir = tempfile::tempdir().expect("directory");
            let payment = Payment {
                id: payment_id.as_str(),
                hold: "RES-4",
                decimal: "500.00",
                minor: "50000",
            };
            let evidence = Evidence::new(payment.id, decision);
            let mut cell = pack.funded(&dir.path().join("cell.sqlite"), &evidence.receipt);
            payment.prepare(&pack, &mut cell);
            perform(&mut cell, &evidence.dispatch);
            let before = cell.owner().read().dump().expect("before");
            let err = evidence
                .retain(&mut cell, generation)
                .expect_err("refuse intake");
            assert!(
                matches!(err, ReceiptIntakeError::Refused { .. })
                    || (generation == 2
                        && matches!(
                            err,
                            ReceiptIntakeError::DispatchMismatch | ReceiptIntakeError::NotPending
                        )),
                "{err:?}"
            );
            if decision.is_none() {
                let digest = evidence.receipt.content_digest().expect("digest");
                let fences = payment.settlement_versions(&cell, "failed");
                let err = pack
                    .call(
                        &mut cell,
                        "payment.settle",
                        (OP, "failed", 4_000),
                        payment.settle(&digest, payment.hold, "failed", &fences),
                    )
                    .expect_err("no retained receipt");
                assert_eq!(err.code(), "action.receipt_unknown", "{err}");
            }
            assert_eq!(cell.owner().read().dump().expect("after"), before);
        }
    });
}
