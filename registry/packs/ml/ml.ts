import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const ML_VERSION_PRODUCTION_CONSTRAINTS = {
  "lets": [
    {"id":0,"ty":{"kind":"option","inner":{"kind":"bool"}},"op":{"kind":"read","path":{"alias":"self","property":"contracts_passed"}}},
    {"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},
    {
      "id": 35,
      "ty": {"kind":"bool"},
      "op": {
        "kind": "if",
        "cond": 1,
        "then": {
          "lets": [
            {"id":2,"ty":{"kind":"bool"},"op":{"kind":"unwrap","value":0}},
            {
              "id": 33,
              "ty": {"kind":"bool"},
              "op": {
                "kind": "if",
                "cond": 2,
                "then": {
                  "lets": [
                    {"id":3,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":65536}},"op":{"kind":"read","path":{"alias":"self","property":"evaluation_receipt"}}},
                    {"id":4,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":3}},
                    {
                      "id": 31,
                      "ty": {"kind":"bool"},
                      "op": {
                        "kind": "if",
                        "cond": 4,
                        "then": {
                          "lets": [
                            {"id":5,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":65536}},"op":{"kind":"read","path":{"alias":"self","property":"evaluation_revision"}}},
                            {"id":6,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":5}},
                            {
                              "id": 29,
                              "ty": {"kind":"bool"},
                              "op": {
                                "kind": "if",
                                "cond": 6,
                                "then": {
                                  "lets": [
                                    {"id":7,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"unwrap","value":5}},
                                    {"id":8,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"pinned_dataset_revision"}}},
                                    {"id":9,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":8,"rhs":7}},
                                    {
                                      "id": 27,
                                      "ty": {"kind":"bool"},
                                      "op": {
                                        "kind": "if",
                                        "cond": 9,
                                        "then": {
                                          "lets": [
                                            {
                                              "id": 10,
                                              "ty": {"kind":"option","inner":{"kind":"text","maxBytes":65536}},
                                              "op": {"kind":"read","path":{"alias":"self","property":"evaluated_artifact_sha256"}}
                                            },
                                            {"id":11,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":10}},
                                            {
                                              "id": 25,
                                              "ty": {"kind":"bool"},
                                              "op": {
                                                "kind": "if",
                                                "cond": 11,
                                                "then": {
                                                  "lets": [
                                                    {"id":12,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"unwrap","value":10}},
                                                    {"id":13,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"artifact_sha256"}}},
                                                    {"id":14,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":13,"rhs":12}},
                                                    {
                                                      "id": 23,
                                                      "ty": {"kind":"bool"},
                                                      "op": {
                                                        "kind": "if",
                                                        "cond": 14,
                                                        "then": {
                                                          "lets": [
                                                            {
                                                              "id": 15,
                                                              "ty": {"kind":"option","inner":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"}},
                                                              "op": {"kind":"read","path":{"alias":"self","property":"evaluated_artifact_size"}}
                                                            },
                                                            {"id":16,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":15}},
                                                            {
                                                              "id": 21,
                                                              "ty": {"kind":"bool"},
                                                              "op": {
                                                                "kind": "if",
                                                                "cond": 16,
                                                                "then": {
                                                                  "lets": [
                                                                    {"id":17,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"unwrap","value":15}},
                                                                    {
                                                                      "id": 18,
                                                                      "ty": {"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},
                                                                      "op": {"kind":"read","path":{"alias":"self","property":"artifact_size"}}
                                                                    },
                                                                    {"id":19,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":18,"rhs":17}}
                                                                  ],
                                                                  "result": 19
                                                                },
                                                                "otherwise": {"lets":[{"id":20,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":20}
                                                              }
                                                            }
                                                          ],
                                                          "result": 21
                                                        },
                                                        "otherwise": {"lets":[{"id":22,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":22}
                                                      }
                                                    }
                                                  ],
                                                  "result": 23
                                                },
                                                "otherwise": {"lets":[{"id":24,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":24}
                                              }
                                            }
                                          ],
                                          "result": 25
                                        },
                                        "otherwise": {"lets":[{"id":26,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":26}
                                      }
                                    }
                                  ],
                                  "result": 27
                                },
                                "otherwise": {"lets":[{"id":28,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":28}
                              }
                            }
                          ],
                          "result": 29
                        },
                        "otherwise": {"lets":[{"id":30,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":30}
                      }
                    }
                  ],
                  "result": 31
                },
                "otherwise": {"lets":[{"id":32,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":32}
              }
            }
          ],
          "result": 33
        },
        "otherwise": {"lets":[{"id":34,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":34}
      }
    }
  ],
  "result": 35
} as const

const ML_VERSION_PROMOTION_GUARD_PROGRAM = { params: [], body: ML_VERSION_PRODUCTION_CONSTRAINTS } as const

const ML_VERSION_EVIDENCE_INVARIANT_PROGRAM = {
  params: [],
  body: {
    lets: [
      { id: 36, ty: { kind: "enum", values: ["candidate", "evaluated", "production", "retired"] },
        op: { kind: "read", path: { alias: "self", property: "status" } } },
      { id: 37, ty: { kind: "enum", values: ["production"] },
        op: { kind: "const", value: { kind: "enum", value: "production" } } },
      { id: 38, ty: { kind: "bool" }, op: { kind: "bin", fun: "eq", lhs: 36, rhs: 37 } },
      { id: 40, ty: { kind: "bool" }, op: {
        kind: "if", cond: 38, then: ML_VERSION_PRODUCTION_CONSTRAINTS,
        otherwise: { lets: [{ id: 39, ty: { kind: "bool" }, op: { kind: "const", value: { kind: "bool", value: true } } }], result: 39 },
      } },
    ],
    result: 40,
  },
} as const

const ML_MODELVERSIONEVIDENCE_EVALUATED_ON_PINNED_DATASET_RULE = {
  ruleId: "evaluated_on_pinned_dataset",
  ruleVersion: "3",
  params: {},
  output: { kind: "bool" },
  slice: [{ name: "self", objectType: "ml.ModelVersionEvidence", key: "triggerObject" }],
  program: ML_VERSION_EVIDENCE_INVARIANT_PROGRAM,
} as const



// Content digest of `FORECAST_EVALUATOR_MANIFEST` in
// `sdks/python/regression/norn_regression/receipt.py` (`ml.forecast.evaluate` v1).
const FORECAST_EVALUATOR_MANIFEST_DIGEST =
  "sha256:9e9458beea3d97fc34784e42d6d98ae53343ed38b6f6c5211c71a9a4c7c890c6"

const Version = Schema.Struct({
  version_id: Schema.String, // "<model id>@<version>"
  model_id: Schema.String, // the Norn.model definition's id
  version: Schema.String,
  status: Schema.Literals(["candidate", "evaluated", "production", "retired"]),
  training_run: Schema.String, // tracking.Run run_id
  evaluation_run: Schema.String, // tracking.Run run_id
  artifact_uri: Schema.String,
  artifact_sha256: Schema.String,
  artifact_size: Schema.Int,
  input_type: Schema.String,
  input_revision: Schema.String, // the training snapshot: "c<commit>" or "l<load>"
  pinned_dataset_revision: Schema.String, // the evaluation dataset this version must be evaluated on
  evaluation_receipt: Schema.NullOr(Schema.String), // authenticated FunctionReceipt content digest
  evaluation_revision: Schema.NullOr(Schema.String), // snapshot read by the authenticated evaluator
  evaluated_artifact_sha256: Schema.NullOr(Schema.String), // SHA-256 of the model bytes scored by the evaluator
  evaluated_artifact_size: Schema.NullOr(Schema.Int), // byte size of the model bytes scored by the evaluator
  metric_name: Schema.NullOr(Schema.String),
  metric_value: Schema.NullOr(Norn.decimal(9)),
  contracts_passed: Schema.NullOr(Schema.Boolean),
})

export const ModelVersionEvidence = Norn.interfaceType({
  name: "ml.ModelVersionEvidence", title: "Evaluated model version", version: "0.1.0",
  properties: Version,
  invariants: [{
    id: "evaluated_on_pinned_dataset",
    message: "A production model version has an authenticated evaluation receipt on its registered artifact and pinned dataset revision, and every output contract held.",
    classification: "integrity",
    rule: ML_MODELVERSIONEVIDENCE_EVALUATED_ON_PINNED_DATASET_RULE,
  }],
})

const StoredVersion = Schema.Struct({
  version_id: Schema.String,
  model_id: Schema.String,
  version: Schema.String,
  status: Schema.Literals(["candidate", "evaluated", "production", "retired"]),
  training_run: Schema.String,
  evaluation_run: Schema.String,
  artifact_uri: Schema.String,
  artifact_sha256: Schema.String,
  artifact_size: Schema.Int,
  input_type: Schema.String,
  input_revision: Schema.String,
  pinned_dataset_revision: Schema.String,
  evaluation_receipt: Schema.NullOr(Schema.String),
  evaluation_revision: Schema.NullOr(Schema.String),
  evaluated_artifact_sha256: Schema.NullOr(Schema.String),
  evaluated_artifact_size: Schema.NullOr(Schema.Int),
  metric_name: Schema.NullOr(Schema.String),
  metric_value: Schema.NullOr(Norn.decimal(9)),
  contracts_passed: Schema.NullOr(Schema.Boolean),
  registered_by: Schema.String,
})

export const ModelVersion = Norn.type({
  name: "ml.ModelVersion", title: "Model version", version: "0.1.0",
  properties: StoredVersion, implements: [ModelVersionEvidence],
  identity: [{ name: "primary", properties: ["version_id"] }],
  // Stamped from the registering principal only; nobody rewrites it.
  protected: ["registered_by"],
  defaults: { status: "candidate" },
  links: [
    { id: "trained_by", target: "tracking.Run", cardinality: { to: "one", from: "many" } },
    { id: "evaluated_by", target: "tracking.Run", cardinality: { to: "one", from: "many" } },
  ],
  lifecycles: [{ property: "status", initial: ["candidate"], terminal: ["retired"], transitions: [
    { id: "accept_evaluation", from: ["candidate"], to: "evaluated" },
    { id: "promote", from: ["evaluated"], to: "production",
      guards: [ML_VERSION_PROMOTION_GUARD_PROGRAM],
      guardRefusalCode: "core.projection.publication_guard" },
    { id: "retire", from: ["candidate", "evaluated", "production"], to: "retired" },
  ] }],
})

const RegisterInput = Schema.Struct({
  version_id: Schema.String, model_id: Schema.String, version: Schema.String,
  training_run: Schema.String, evaluation_run: Schema.String,
  artifact_uri: Schema.String, artifact_sha256: Schema.String, artifact_size: Schema.Int,
  input_type: Schema.String, input_revision: Schema.String,
  pinned_dataset_revision: Schema.String,
  registered_by: Schema.String,
})

export const RegisterModelVersion = Norn.action({
  id: "ml.modelversion.register", title: "Register a model version", version: "0.1.0",
  input: RegisterInput, output: Schema.Struct({ version_id: Schema.String }),
  scopeRequired: ["orgId", "environmentId"], idempotent: true, ledgered: true,
  access: { artifactId: "ml.access.policy", version: "0.1.0" },
  // The server stamps the registering principal; a caller never supplies it.
  fromCaller: ["registered_by"],
  slice: [
    { name: "training", type: "tracking.Run", key: { property: { from: "input", property: "training_run" } } },
    { name: "evaluation", type: "tracking.Run", key: { property: { from: "input", property: "evaluation_run" } } },
  ],
  // Both runs finished: a version is never registered from a run still writing, or one that failed.
  preconditions: [
    Norn.expression(
      Schema.Struct({
        slice: Schema.Struct({
          training: Schema.Struct({ status: Schema.String }),
          evaluation: Schema.Struct({ status: Schema.String }),
        }),
      }),
      (ctx) => ctx.slice.training.status === "FINISHED" && ctx.slice.evaluation.status === "FINISHED",
      { root: "context" },
    ),
  ],
  createLinks: [
    { link: "trained_by", targetType: "tracking.Run", targetIdField: "training_run" },
    { link: "evaluated_by", targetType: "tracking.Run", targetIdField: "evaluation_run" },
  ],
  writes: [{ type: ModelVersion, change: "created" }],
  effect: { kind: "upsert_input_object", type: ModelVersion, objectIdField: "version_id", writeMode: { kind: "create_only" } },
})

export const AcceptModelEvaluation = Norn.action({
  id: "ml.modelversion.accept_evaluation", title: "Accept an authenticated model evaluation receipt", version: "0.1.0",
  input: Schema.Struct({ version_id: Schema.String, evaluation_receipt: Schema.String }),
  output: Schema.Struct({ version_id: Schema.String }),
  scopeRequired: ["orgId", "environmentId"], idempotent: false, ledgered: true,
  access: { artifactId: "ml.access.policy", version: "0.1.0" },
  writes: [{ type: ModelVersion, change: "modified" }],
  effect: {
    kind: "fire_transition",
    type: ModelVersion,
    objectIdField: "version_id",
    lifecycle: "status",
    transition: "accept_evaluation",
    acceptReceipt: {
      referenceField: "evaluation_receipt",
      manifestDigest: FORECAST_EVALUATOR_MANIFEST_DIGEST,
      digestProperty: "evaluation_receipt",
      resultBindings: {
        evaluation_revision: "evaluation_revision",
        evaluated_artifact_sha256: "evaluated_artifact_sha256",
        evaluated_artifact_size: "evaluated_artifact_size",
        metric_name: "metric_name",
        metric_value: "metric_value",
        contracts_passed: "contracts_passed",
      },
    },
  },
})

/**
 * Approval-gated (APPROVAL-1): `promote.approval.json` beside this file installs
 * the gate, so an admin or owner decides each call; the promotion law still
 * decides the committed call.
 */
export const PromoteModelVersion = Norn.action({
  id: "ml.modelversion.promote", title: "Promote a model version to production", version: "0.1.0",
  input: Schema.Struct({ version_id: Schema.String }), output: Schema.Struct({ version_id: Schema.String }),
  scopeRequired: ["orgId", "environmentId"], idempotent: true, ledgered: true,
  access: { artifactId: "ml.access.policy", version: "0.1.0" },
  writes: [{ type: ModelVersion, change: "modified" }],
  effect: { kind: "fire_transition", type: ModelVersion, objectIdField: "version_id", lifecycle: "status", transition: "promote" },
  independentOf: ["registered_by"],
})

export const RetireModelVersion = Norn.action({
  id: "ml.modelversion.retire", title: "Retire a model version", version: "0.1.0",
  input: Schema.Struct({ version_id: Schema.String }), output: Schema.Struct({ version_id: Schema.String }),
  scopeRequired: ["orgId", "environmentId"], idempotent: true, ledgered: true,
  access: { artifactId: "ml.access.policy", version: "0.1.0" },
  writes: [{ type: ModelVersion, change: "modified" }],
  effect: { kind: "fire_transition", type: ModelVersion, objectIdField: "version_id", lifecycle: "status", transition: "retire" },
  // Separation of duties: whoever registered a version never retires it either.
  independentOf: ["registered_by"],
})

const Batch = Schema.Struct({
  batch_id: Schema.String,
  model_version: Schema.String, // the ml.ModelVersion version_id applied
  input_type: Schema.String, // the scored object type
  input_revision: Schema.String, // the snapshot of the input rows the batch scored
  rows: Schema.Int, // predictions written, one per input row
  status: Schema.Literals(["recorded"]),
})

export const PredictionBatch = Norn.type({
  name: "ml.PredictionBatch", title: "Prediction batch", version: "0.1.0",
  properties: Batch,
  identity: [{ name: "primary", properties: ["batch_id"] }],
  defaults: { status: "recorded" },
  links: [
    { id: "applied", target: "ml.ModelVersion", cardinality: { to: "one", from: "many" } },
  ],
})

/** Create-only, and only for a version in production: a candidate or retired version is never applied. */
export const RecordPredictionBatch = Norn.action({
  id: "ml.predictionbatch.record", title: "Record a prediction batch", version: "0.1.0",
  input: Schema.Struct({
    batch_id: Schema.String, model_version: Schema.String, input_type: Schema.String,
    input_revision: Schema.String, rows: Schema.Int,
  }),
  output: Schema.Struct({ batch_id: Schema.String }),
  scopeRequired: ["orgId", "environmentId"], idempotent: true, ledgered: true,
  access: { artifactId: "ml.access.policy", version: "0.1.0" },
  slice: [
    { name: "version", type: "ml.ModelVersion", key: { property: { from: "input", property: "model_version" } } },
  ],
  preconditions: [Norn.expression(Schema.Struct({ slice: Schema.Struct({ version: Version }) }), (input) => input.slice.version.status === "production")],
  createLinks: [
    { link: "applied", targetType: "ml.ModelVersion", targetIdField: "model_version" },
  ],
  writes: [{ type: PredictionBatch, change: "created" }],
  effect: { kind: "upsert_input_object", type: PredictionBatch, objectIdField: "batch_id", writeMode: { kind: "create_only" } },
})

export const PromotionPolicy = Norn.law({
  id: "ml.promotion_policy.law", title: "No promotion without an evaluation on the pinned dataset", version: "0.1.0",
  law: { lawVersion: "0.1", id: "ml.promotion_policy", owner: "ml",
    severity: "error", rationale: "A model version reaches production only when its evaluation run read the pinned dataset revision and every declared output contract held.",
    provenance: { source: "authoring_sdk", sourcePath: "registry/packs/ml/ml.ts" },
    scope: { root: { kind: "entity", id: "ml.ModelVersion" }, objectTypes: ["ml.ModelVersion"] },
    subject: "ml.ModelVersion", modality: { kind: "always" },
    response: { kind: "invariant", objectType: "ml.ModelVersion", invariantId: "evaluated_on_pinned_dataset" },
  },
  dependencies: [{ artifactId: "ml.ModelVersion.entity", kind: "entity", version: "0.1.0", required: true }],
})

// Who may call the ml actions on a hosted cell: members register, request
// promotion (decided through the approval gate) and record prediction
// batches; admins and owners retire, in the org and environment.
export const MlAccess = Norn.access({
  id: "ml.access", title: "Model versions", version: "0.1.0",
  rules: [
    { ruleId: "read_versions", actions: ["norn.read"], resourceType: ModelVersion,
      scope: { dimensions: ["org", "environment"] }, allOf: [{ role: { anyOf: ["member", "admin", "owner"] } }] },
    { ruleId: "read_batches", actions: ["norn.read"], resourceType: PredictionBatch,
      scope: { dimensions: ["org", "environment"] }, allOf: [{ role: { anyOf: ["member", "admin", "owner"] } }] },
    { ruleId: "register", actions: [RegisterModelVersion], resourceType: ModelVersion,
      scope: { dimensions: ["org", "environment"] }, allOf: [{ role: { anyOf: ["member", "admin", "owner"] } }] },
    { ruleId: "accept_evaluation", actions: [AcceptModelEvaluation], resourceType: ModelVersion,
      scope: { dimensions: ["org", "environment"] }, allOf: [{ role: { anyOf: ["member", "admin", "owner"] } }] },
    { ruleId: "promote", actions: [PromoteModelVersion], resourceType: ModelVersion,
      scope: { dimensions: ["org", "environment"] }, allOf: [{ role: { anyOf: ["member", "admin", "owner"] } }] },
    { ruleId: "apply", actions: [RecordPredictionBatch], resourceType: PredictionBatch,
      scope: { dimensions: ["org", "environment"] }, allOf: [{ role: { anyOf: ["member", "admin", "owner"] } }] },
    { ruleId: "retire", actions: [RetireModelVersion], resourceType: ModelVersion,
      scope: { dimensions: ["org", "environment"] }, allOf: [{ role: { anyOf: ["admin", "owner"] } }] },
  ],
})
