import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const PriorityTier = Schema.Literals([
  "constitutional_hard",
  "safety_harm_floor",
  "legal_normative",
  "strategic_mission",
  "operational_target",
])

const HardTier = Schema.Literals(["constitutional_hard", "safety_harm_floor", "legal_normative"])

export const Driver = Norn.type({
  name: "goals.Driver",
  role: "thing",
  title: "Driver",
  version: "0.1.0",
  description: "External or internal force motivating goals (ArchiMate 3.2 / OMG BMM).",
  properties: Schema.Struct({
    id: Schema.String,
    name: Schema.String,
    source_kind: Schema.Literals(["regulatory", "clinical_safety", "fiscal", "operational", "strategic", "ethical"]),
    description: Schema.NullOr(Schema.String),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
})

export const Assessment = Norn.type({
  name: "goals.Assessment",
  role: "thing",
  title: "Assessment",
  version: "0.1.0",
  description: "Evaluated state or risk analysis of a Driver.",
  properties: Schema.Struct({
    id: Schema.String,
    summary: Schema.String,
    severity: Schema.Literals(["low", "medium", "high", "critical"]),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "driver", description: "Motivating driver.", target: Driver, cardinality: { to: "one", from: "many", required: true } },
  ],
})

export const Goal = Norn.type({
  name: "goals.Goal",
  role: "thing",
  title: "Goal",
  version: "0.1.0",
  description: "Desired end-state owned by an organization, department, or ministry with a lexicographic priority tier.",
  properties: Schema.Struct({
    id: Schema.String,
    name: Schema.String,
    priority_tier: PriorityTier,
    scope_owner: Schema.String,
    status: Schema.Literals(["proposed", "active", "achieved", "retired"]),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "parent", description: "Parent goal.", target: "goals.Goal", cardinality: { to: "one", from: "many" } },
    { id: "driver", description: "Motivating driver.", target: Driver, cardinality: { to: "one", from: "many" } },
  ],
})

export const Constraint = Norn.type({
  name: "goals.Constraint",
  role: "thing",
  title: "Constraint",
  version: "0.1.0",
  description: "Non-negotiable hard constraint defining feasible region S_0; constitutional and safety/harm floors are strictly non-compensatory.",
  properties: Schema.Struct({
    id: Schema.String,
    name: Schema.String,
    metric_expr: Schema.NullOr(Schema.String),
    predicate_expr: Schema.String,
    priority_tier: HardTier,
    non_compensatory: Schema.Boolean,
    lower_bound: Schema.NullOr(Schema.Int),
    upper_bound: Schema.NullOr(Schema.Int),
    unit_code: Schema.NullOr(Schema.String),
    scope_owner: Schema.NullOr(Schema.String),
    source_artifact_id: Schema.NullOr(Schema.String),
    rationale: Schema.String,
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "goal", description: "Parent goal.", target: Goal, cardinality: { to: "one", from: "many", required: true } },
  ],
})

export const ConstraintSafetyNonCompensatory = Norn.law("safety_non_compensatory", {
  on: Constraint,
  must: (self) =>
    (self.priority_tier !== "constitutional_hard" && self.priority_tier !== "safety_harm_floor") ||
    self.non_compensatory === true,
  because: "Hard constitutional and patient/human safety floors cannot be traded off into monetary penalties (#48).",
})

export const Contribution = Norn.type({
  name: "goals.Contribution",
  role: "thing",
  title: "Contribution",
  version: "0.1.0",
  description: "Typed contribution edge between a local goal and a parent org/ministry goal for conflict and sub-optimization analysis.",
  properties: Schema.Struct({
    id: Schema.String,
    effect: Schema.Literals(["supports", "hurts", "refines", "conflicts_with", "trades_off_against"]),
    rationale: Schema.NullOr(Schema.String),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "source_goal", description: "Contributing goal.", target: Goal, cardinality: { to: "one", from: "many", required: true } },
    { id: "target_goal", description: "Impacted goal.", target: Goal, cardinality: { to: "one", from: "many", required: true } },
  ],
})

export const Delegation = Norn.type({
  name: "goals.Delegation",
  role: "thing",
  title: "Delegation",
  version: "0.1.0",
  description: "Delegation of a higher-level goal to a department, ministry, or agent principal with explicit accountability.",
  properties: Schema.Struct({
    id: Schema.String,
    delegator_principal: Schema.String,
    delegatee_principal: Schema.String,
    max_scope: Schema.String,
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "goal", description: "Delegated goal.", target: Goal, cardinality: { to: "one", from: "many", required: true } },
  ],
})

export const Objective = Norn.type({
  name: "goals.Objective",
  role: "thing",
  title: "Objective",
  version: "0.1.0",
  description: "Quantified optimization target bound to a metric expression, unit, and preemptive lexicographic priority tier.",
  properties: Schema.Struct({
    id: Schema.String,
    name: Schema.String,
    metric_expr: Schema.String,
    direction: Schema.Literals(["maximize", "minimize", "satisfy_band", "achieve_threshold"]),
    priority_tier: PriorityTier,
    scope_owner: Schema.String,
    target_value: Schema.NullOr(Schema.Int),
    lower_bound: Schema.NullOr(Schema.Int),
    upper_bound: Schema.NullOr(Schema.Int),
    unit_code: Schema.NullOr(Schema.String),
    weight: Schema.NullOr(Schema.Int),
    epsilon_tolerance: Schema.NullOr(Schema.Int),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "goal", description: "Parent goal.", target: Goal, cardinality: { to: "one", from: "many", required: true } },
  ],
})

export const ObjectiveNonNegativeWeight = Norn.law("non_negative_weight", {
  on: Objective,
  must: (self) => (self.weight ?? 0) >= 0,
  because: "Within a lexicographic tier, objective weights must be >= 0 (#48).",
})

export const ObjectiveValidBounds = Norn.law("valid_bounds", {
  on: Objective,
  must: (self) =>
    self.lower_bound === null ||
    self.upper_bound === null ||
    (self.lower_bound ?? 0) <= (self.upper_bound ?? 0),
  because: "A quantified objective cannot declare an empty inverted interval (#48).",
})

export const Outcome = Norn.type({
  name: "goals.Outcome",
  role: "thing",
  title: "Outcome",
  version: "0.1.0",
  description: "Observed realized measurement against an Objective or Goal.",
  properties: Schema.Struct({
    id: Schema.String,
    observed_value: Schema.Int,
    unit_code: Schema.NullOr(Schema.String),
    status: Schema.Literals(["met", "missed", "in_progress"]),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "objective", description: "Measured objective.", target: Objective, cardinality: { to: "one", from: "many", required: true } },
    { id: "goal", description: "Measured goal.", target: Goal, cardinality: { to: "one", from: "many", required: true } },
  ],
})

export const Softgoal = Norn.type({
  name: "goals.Softgoal",
  role: "thing",
  title: "Softgoal",
  version: "0.1.0",
  description: "Qualitative non-functional criterion (GRL / i*) refined into measurable Objectives and Constraints.",
  properties: Schema.Struct({
    id: Schema.String,
    name: Schema.String,
    criterion: Schema.String,
    priority_tier: PriorityTier,
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "goal", description: "Parent goal.", target: Goal, cardinality: { to: "one", from: "many" } },
  ],
})

const RegisterGoalInput = Schema.Struct({
  id: Schema.String,
  name: Schema.String,
  priority_tier: PriorityTier,
  scope_owner: Schema.String,
  status: Schema.Literals(["proposed", "active", "achieved", "retired"]),
})

export const RegisterGoal = Norn.action({
  id: "goals.goal.register",
  title: "Register a goal",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: RegisterGoalInput,
  output: Schema.Struct({ id: Schema.String }),
  writes: [{ type: Goal, change: "created" }],
  effect: { kind: "upsert_input_object", type: Goal, objectIdField: "id", writeMode: { kind: "create_only" } },
})

const RegisterConstraintInput = Schema.Struct({
  id: Schema.String,
  goal_id: Schema.String,
  name: Schema.String,
  metric_expr: Schema.optionalKey(Schema.NullOr(Schema.String)),
  predicate_expr: Schema.String,
  priority_tier: HardTier,
  non_compensatory: Schema.Boolean,
  lower_bound: Schema.optionalKey(Schema.NullOr(Schema.Int)),
  upper_bound: Schema.optionalKey(Schema.NullOr(Schema.Int)),
  unit_code: Schema.NullOr(Schema.String),
  scope_owner: Schema.optionalKey(Schema.NullOr(Schema.String)),
  source_artifact_id: Schema.optionalKey(Schema.NullOr(Schema.String)),
  rationale: Schema.String,
})

export const RegisterConstraint = Norn.action({
  id: "goals.constraint.register",
  title: "Register a hard goal constraint",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: RegisterConstraintInput,
  output: Schema.Struct({ id: Schema.String }),
  slice: [{ name: "goal", type: Goal, key: { property: { from: "input", property: "goal_id" } } }],
  preconditions: [
    Norn.expression(
      Schema.Struct({ input: RegisterConstraintInput }),
      (ctx) =>
        (ctx.input.priority_tier !== "constitutional_hard" &&
          ctx.input.priority_tier !== "safety_harm_floor") ||
        ctx.input.non_compensatory === true,
      { root: "context" },
    ),
    Norn.expression(
      Schema.Struct({ input: RegisterConstraintInput }),
      (ctx) =>
        ctx.input.lower_bound === null ||
        ctx.input.upper_bound === null ||
        (ctx.input.lower_bound ?? 0) <= (ctx.input.upper_bound ?? 0),
      { root: "context" },
    ),
  ],
  writes: [{ type: Constraint, change: "created" }],
  createLinks: [{ link: "goal", targetType: Goal, targetIdField: "goal_id" }],
  effect: { kind: "upsert_input_object", type: Constraint, objectIdField: "id", writeMode: { kind: "create_only" } },
})

const RegisterObjectiveInput = Schema.Struct({
  id: Schema.String,
  goal_id: Schema.String,
  name: Schema.String,
  metric_expr: Schema.String,
  direction: Schema.Literals(["maximize", "minimize", "satisfy_band", "achieve_threshold"]),
  priority_tier: PriorityTier,
  scope_owner: Schema.String,
  target_value: Schema.NullOr(Schema.Int),
  lower_bound: Schema.NullOr(Schema.Int),
  upper_bound: Schema.NullOr(Schema.Int),
  unit_code: Schema.NullOr(Schema.String),
  weight: Schema.NullOr(Schema.Int),
  epsilon_tolerance: Schema.NullOr(Schema.Int),
})

export const RegisterObjective = Norn.action({
  id: "goals.objective.register",
  title: "Register a quantified goal objective",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: RegisterObjectiveInput,
  output: Schema.Struct({ id: Schema.String }),
  slice: [{ name: "goal", type: Goal, key: { property: { from: "input", property: "goal_id" } } }],
  preconditions: [
    Norn.expression(
      Schema.Struct({ input: RegisterObjectiveInput }),
      (ctx) =>
        (ctx.input.weight ?? 0) >= 0 &&
        (ctx.input.lower_bound === null ||
          ctx.input.upper_bound === null ||
          (ctx.input.lower_bound ?? 0) <= (ctx.input.upper_bound ?? 0)),
      { root: "context" },
    ),
  ],
  writes: [{ type: Objective, change: "created" }],
  createLinks: [{ link: "goal", targetType: Goal, targetIdField: "goal_id" }],
  effect: { kind: "upsert_input_object", type: Objective, objectIdField: "id", writeMode: { kind: "create_only" } },
})
