import { Schema } from "effect"
import { Norn } from "@norn/authoring"
import { ISO_4217 } from "../../core/src/currencies.ts"

const REA_NONNEGATIVE_QUANTITY_PROGRAM = {
  "params": [],
  "body": {
    "lets": [
      {"id":0,"ty":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},"op":{"kind":"read","path":{"alias":"self","property":"quantity"}}},
      {"id":1,"ty":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},"op":{"kind":"const","value":{"kind":"decimal","value":"0"}}},
      {"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":0,"rhs":1}}
    ],
    "result": 2
  }
} as const

const REA_POSITIVE_QUANTITY_PROGRAM = {
  "params": [],
  "body": {
    "lets": [
      {"id":0,"ty":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},"op":{"kind":"read","path":{"alias":"self","property":"quantity"}}},
      {"id":1,"ty":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},"op":{"kind":"const","value":{"kind":"decimal","value":"0"}}},
      {"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}
    ],
    "result": 2
  }
} as const

const REA_SINGLE_MEASURE_PROGRAM = {
  "params": [],
  "body": {
    "lets": [
      {"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":256}},"op":{"kind":"read","path":{"alias":"self","property":"unit"}}},
      {"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},
      {"id":2,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":560}},"op":{"kind":"read","path":{"alias":"self","property":"currency"}}},
      {"id":3,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":2}},
      {"id":4,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"not","arg":1}},
      {"id":5,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"not","arg":3}},
      {"id":6,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"and","lhs":1,"rhs":5}},
      {"id":7,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"and","lhs":4,"rhs":3}},
      {"id":8,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"or","lhs":6,"rhs":7}}
    ],
    "result": 8
  }
} as const

const REA_COMMITMENT_SINGLE_MEASURE_PROGRAM = {
  "params": [],
  "body": {
    "lets": [
      {"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":256}},"op":{"kind":"read","path":{"alias":"self","property":"unit"}}},
      {"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},
      {"id":2,"ty":{"kind":"option","inner":{"kind":"currency"}},"op":{"kind":"read","path":{"alias":"self","property":"currency"}}},
      {"id":3,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":2}},
      {"id":4,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"not","arg":1}},
      {"id":5,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"not","arg":3}},
      {"id":6,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"and","lhs":1,"rhs":5}},
      {"id":7,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"and","lhs":4,"rhs":3}},
      {"id":8,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"or","lhs":6,"rhs":7}}
    ],
    "result": 8
  }
} as const

const REA_NONZERO_AMOUNT_PROGRAM = {
  "params": [],
  "body": {
    "lets": [
      {"id":0,"ty":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},"op":{"kind":"read","path":{"alias":"self","property":"amount"}}},
      {"id":1,"ty":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},"op":{"kind":"const","value":{"kind":"decimal","value":"0"}}},
      {"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":0,"rhs":1}}
    ],
    "result": 2
  }
} as const

const REA_POSITIVE_AMOUNT_PROGRAM = {
  "params": [],
  "body": {
    "lets": [
      {"id":0,"ty":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},"op":{"kind":"read","path":{"alias":"self","property":"amount"}}},
      {"id":1,"ty":{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"},"op":{"kind":"const","value":{"kind":"decimal","value":"0"}}},
      {"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}
    ],
    "result": 2
  }
} as const

const CORE_RESOURCE_NON_NEGATIVE_QUANTITY_RULE = {
  ruleId: "non_negative_quantity",
  ruleVersion: "3",
  params: {},
  output: { kind: "bool" },
  slice: [{ name: "self", objectType: "core.Resource", key: "triggerObject" }],
  program: REA_NONNEGATIVE_QUANTITY_PROGRAM,
} as const

const CORE_RESOURCE_SINGLE_MEASURE_RULE = {
  ruleId: "single_measure",
  ruleVersion: "3",
  params: {},
  output: { kind: "bool" },
  slice: [{ name: "self", objectType: "core.Resource", key: "triggerObject" }],
  program: REA_SINGLE_MEASURE_PROGRAM,
} as const

const CORE_COMMITMENT_POSITIVE_QUANTITY_RULE = {
  ruleId: "positive_quantity",
  ruleVersion: "3",
  params: {},
  output: { kind: "bool" },
  slice: [{ name: "self", objectType: "core.Commitment", key: "triggerObject" }],
  program: REA_POSITIVE_QUANTITY_PROGRAM,
} as const

const CORE_COMMITMENT_SINGLE_MEASURE_RULE = {
  ruleId: "single_measure",
  ruleVersion: "3",
  params: {},
  output: { kind: "bool" },
  slice: [{ name: "self", objectType: "core.Commitment", key: "triggerObject" }],
  program: REA_COMMITMENT_SINGLE_MEASURE_PROGRAM,
} as const

const CORE_HOLD_POSITIVE_QUANTITY_RULE = {
  ruleId: "positive_quantity",
  ruleVersion: "3",
  params: {},
  output: { kind: "bool" },
  slice: [{ name: "self", objectType: "core.Hold", key: "triggerObject" }],
  program: REA_POSITIVE_QUANTITY_PROGRAM,
} as const

const CORE_HOLD_SINGLE_MEASURE_RULE = {
  ruleId: "single_measure",
  ruleVersion: "3",
  params: {},
  output: { kind: "bool" },
  slice: [{ name: "self", objectType: "core.Hold", key: "triggerObject" }],
  program: REA_SINGLE_MEASURE_PROGRAM,
} as const

const CORE_ECONOMICEVENT_POSITIVE_QUANTITY_RULE = {
  ruleId: "positive_quantity",
  ruleVersion: "3",
  params: {},
  output: { kind: "bool" },
  slice: [{ name: "self", objectType: "core.EconomicEvent", key: "triggerObject" }],
  program: REA_POSITIVE_QUANTITY_PROGRAM,
} as const

const CORE_ECONOMICEVENT_SINGLE_MEASURE_RULE = {
  ruleId: "single_measure",
  ruleVersion: "3",
  params: {},
  output: { kind: "bool" },
  slice: [{ name: "self", objectType: "core.EconomicEvent", key: "triggerObject" }],
  program: REA_SINGLE_MEASURE_PROGRAM,
} as const

const CORE_LEDGEREFFECT_NON_ZERO_AMOUNT_RULE = {
  ruleId: "non_zero_amount",
  ruleVersion: "3",
  params: {},
  output: { kind: "bool" },
  slice: [{ name: "self", objectType: "core.LedgerEffect", key: "triggerObject" }],
  program: REA_NONZERO_AMOUNT_PROGRAM,
} as const

const CORE_CLAIM_POSITIVE_AMOUNT_RULE = {
  ruleId: "positive_amount",
  ruleVersion: "3",
  params: {},
  output: { kind: "bool" },
  slice: [{ name: "self", objectType: "core.Claim", key: "triggerObject" }],
  program: REA_POSITIVE_AMOUNT_PROGRAM,
} as const



export const Agent = Norn.interfaceType({
  name: "core.Agent",
  role: "thing",
  title: "Agent",
  version: "0.2.0",
  description: "An actor that holds resources, takes part in economic events and makes commitments: a person, an organisation or a system (REA agent).",
  dependencies: [
    { artifactId: "core.value_types.entity", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({
    display_name: Norn.ref("core.display_name"),
    kind: Schema.Literals(["person", "organization", "system"]),
  }),
})

export const AgentRole = Norn.interfaceType({
  name: "core.AgentRole",
  title: "Agent role",
  version: "0.2.0",
  description: "A role an agent plays over a period (customer, supplier, employee, carrier). A role is a relationship, not a subtype of the agent.",
  dependencies: [
    { artifactId: "core.value_types.entity", version: "0.2.0", kind: "entity" },
    { artifactId: "std.value_types.entity", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({
    role: Norn.ref("core.code"),
    valid_from: Schema.NullOr(Norn.ref("iso8601.date")),
    valid_to: Schema.NullOr(Norn.ref("iso8601.date")),
  }),
  links: [
    { id: "agent", description: "The agent playing the role.", target: Agent, cardinality: { to: "one", from: "many", required: true } },
    { id: "counterparty", description: "The agent the role is held towards, when it is not the business itself.", target: Agent, cardinality: { to: "one", from: "many" } },
  ],
})

export const Resource = Norn.interfaceType({
  name: "core.Resource",
  role: "thing",
  title: "Resource",
  version: "0.2.0",
  description: "Something of value that is conserved: goods, money, time, capacity or a right, held as a quantity in exactly one unit (a UCUM unit, or a currency for money). `valuation_method` is the governed parameter of core.law.stock_valuation (FIFO or moving average); it is null for a resource that is not valued.",
  dependencies: [
    { artifactId: "core.value_types.entity", version: "0.2.0", kind: "entity" },
    { artifactId: "std.value_types.entity", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({
    resource_code: Norn.ref("core.code"),
    quantity: Norn.ref("core.quantity"),
    unit: Schema.NullOr(Norn.ref("ucum.unit_code")),
    currency: Schema.NullOr(Norn.ref("core.code")),
    valuation_method: Schema.NullOr(Schema.Literals(["fifo", "moving_average"])),
  }),
  links: [
    { id: "owner", description: "The agent that owns the resource.", target: Agent, cardinality: { to: "one", from: "many" } },
    { id: "custodian", description: "The agent that holds the resource, when it is not the owner.", target: Agent, cardinality: { to: "one", from: "many" } },
  ],
  invariants: [
    {
      id: "non_negative_quantity",
      message: "A resource quantity must be non-negative.",
      classification: "integrity",
      rule: CORE_RESOURCE_NON_NEGATIVE_QUANTITY_RULE,
    },
    {
      id: "single_measure",
      message: "A resource must carry either a unit or a currency, never both or neither.",
      classification: "integrity",
      rule: CORE_RESOURCE_SINGLE_MEASURE_RULE,
    },
  ],
})

export const Commitment = Norn.interfaceType({
  name: "core.Commitment",
  role: "happening",
  title: "Commitment",
  version: "0.2.0",
  description: "A promise of a future economic event: an order line, a contract term, a subscription period. It ends fulfilled, cancelled or breached and is never dropped (DEMO request, promise, execute).",
  dependencies: [
    { artifactId: "core.value_types.entity", version: "0.2.0", kind: "entity" },
    { artifactId: "std.value_types.entity", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({
    status: Schema.Literals(["requested", "promised", "fulfilled", "cancelled", "breached"]),
    due_at: Norn.ref("iso8601.timestamp"),
    quantity: Norn.ref("core.quantity"),
    unit: Schema.NullOr(Norn.ref("ucum.unit_code")),
    currency: Schema.NullOr(Schema.Literals(ISO_4217)),
  }),
  links: [
    { id: "provider", description: "The agent that promised to give.", target: Agent, cardinality: { to: "one", from: "many", required: true } },
    { id: "receiver", description: "The agent the promise is made to.", target: Agent, cardinality: { to: "one", from: "many", required: true } },
    { id: "resource", description: "The resource promised.", target: Resource, cardinality: { to: "one", from: "many" } },
  ],
  invariants: [
    {
      id: "positive_quantity",
      message: "A commitment quantity must be strictly positive.",
      classification: "integrity",
      rule: CORE_COMMITMENT_POSITIVE_QUANTITY_RULE,
    },
    {
      id: "single_measure",
      message: "A commitment must carry either a unit or a currency, never both or neither.",
      classification: "integrity",
      rule: CORE_COMMITMENT_SINGLE_MEASURE_RULE,
    },
  ],
  lifecycles: [
    {
      property: "status",
      initial: ["requested", "promised"],
      terminal: ["fulfilled", "cancelled", "breached"],
      immutable: ["fulfilled", "cancelled", "breached"],
      endings: {
        fulfilled: "completed",
        cancelled: "cancelled",
        breached: "breached_visible",
      },
      transitions: [
        { id: "promise", from: ["requested"], to: "promised" },
        { id: "fulfil", from: ["promised"], to: "fulfilled" },
        { id: "cancel", from: ["requested", "promised"], to: "cancelled" },
        { id: "breach", from: ["requested", "promised"], to: "breached" },
      ],
    },
  ],
})

export const Hold = Norn.interfaceType({
  name: "core.Hold",
  role: "happening",
  title: "Hold",
  version: "0.2.0",
  description: "A quantity set aside against a balance: an escrow, a stock reservation or a use of a quota. A hold is released, consumed or expires, and never exceeds what is available (core.law.escrow_non_negative).",
  dependencies: [
    { artifactId: "core.value_types.entity", version: "0.2.0", kind: "entity" },
    { artifactId: "std.value_types.entity", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({
    status: Schema.Literals(["open", "released", "consumed", "expired"]),
    quantity: Norn.ref("core.quantity"),
    unit: Schema.NullOr(Norn.ref("ucum.unit_code")),
    currency: Schema.NullOr(Norn.ref("core.code")),
    expires_at: Schema.NullOr(Norn.ref("iso8601.timestamp")),
  }),
  links: [
    { id: "resource", description: "The resource held.", target: Resource, inverse: "holds", cardinality: { to: "one", from: "many", required: true } },
    { id: "holder", description: "The agent the quantity is held for.", target: Agent, cardinality: { to: "one", from: "many", required: true } },
    { id: "secures", description: "The commitment the hold secures, if any.", target: Commitment, cardinality: { to: "one", from: "many" } },
  ],
  invariants: [
    {
      id: "positive_quantity",
      message: "A hold quantity must be strictly positive.",
      classification: "integrity",
      rule: CORE_HOLD_POSITIVE_QUANTITY_RULE,
    },
    {
      id: "single_measure",
      message: "A hold must carry either a unit or a currency, never both or neither.",
      classification: "integrity",
      rule: CORE_HOLD_SINGLE_MEASURE_RULE,
    },
  ],
  lifecycles: [
    {
      property: "status",
      initial: ["open"],
      terminal: ["released", "consumed", "expired"],
      immutable: ["released", "consumed", "expired"],
      endings: {
        consumed: "completed",
        released: "compensated",
        expired: "cancelled",
      },
      transitions: [
        { id: "consume", from: ["open"], to: "consumed" },
        { id: "release", from: ["open"], to: "released" },
        { id: "expire", from: ["open"], to: "expired" },
      ],
    },
  ],
})

export const EconomicEvent = Norn.interfaceType({
  name: "core.EconomicEvent",
  role: "happening",
  title: "Economic event",
  version: "0.2.0",
  description: "A posted change of resources. A transfer moves ownership or custody from provider to receiver; a transformation consumes inputs and produces outputs. Posted events are immutable; a correction is a new event that reverses its original.",
  dependencies: [
    { artifactId: "core.value_types.entity", version: "0.2.0", kind: "entity" },
    { artifactId: "std.value_types.entity", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({
    action: Schema.Literals(["transfer_ownership", "transfer_custody", "consume", "produce"]),
    occurred_at: Norn.ref("iso8601.timestamp"),
    quantity: Norn.ref("core.quantity"),
    unit: Schema.NullOr(Norn.ref("ucum.unit_code")),
    currency: Schema.NullOr(Norn.ref("core.code")),
  }),
  links: [
    { id: "provider", description: "The agent giving up the resource, or performing the transformation.", target: Agent, cardinality: { to: "one", from: "many", required: true } },
    { id: "receiver", description: "The agent receiving the resource; for a transformation, the agent the output belongs to.", target: Agent, cardinality: { to: "one", from: "many", required: true } },
    { id: "resource", description: "The resource moved, consumed or produced.", target: Resource, cardinality: { to: "one", from: "many", required: true } },
    { id: "fulfils", description: "The commitment this event fulfils, in whole or in part.", target: Commitment, cardinality: { to: "one", from: "many" } },
    { id: "reverses", description: "The posted event this event exactly reverses.", target: "core.EconomicEvent", cardinality: { to: "one", from: "one" } },
  ],
  invariants: [
    {
      id: "positive_quantity",
      message: "An economic event quantity must be strictly positive.",
      classification: "integrity",
      rule: CORE_ECONOMICEVENT_POSITIVE_QUANTITY_RULE,
    },
    {
      id: "single_measure",
      message: "An economic event must carry either a unit or a currency, never both or neither.",
      classification: "integrity",
      rule: CORE_ECONOMICEVENT_SINGLE_MEASURE_RULE,
    },
  ],
})

export const LedgerEffect = Norn.interfaceType({
  name: "core.LedgerEffect",
  role: "happening",
  title: "Ledger effect",
  version: "0.2.0",
  description: "The value view of an economic event: one signed amount on one account. A positive amount is a debit and a negative one a credit; the side is presentation only and is never stored. The effects posted together balance (core.law.value_conservation).",
  dependencies: [
    { artifactId: "core.value_types.entity", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({
    account_code: Norn.ref("core.code"),
    amount: Norn.ref("core.money_amount"),
    currency: Norn.ref("core.code"),
  }),
  links: [
    { id: "event", description: "The economic event this effect values.", target: EconomicEvent, cardinality: { to: "one", from: "many", required: true } },
  ],
  invariants: [
    {
      id: "non_zero_amount",
      message: "A ledger effect amount must be non-zero.",
      classification: "integrity",
      rule: CORE_LEDGEREFFECT_NON_ZERO_AMOUNT_RULE,
    },
  ],
})

export const Claim = Norn.interfaceType({
  name: "core.Claim",
  role: "thing",
  title: "Claim",
  version: "0.2.0",
  description: "An economic claim: a right to receive resources, such as an invoice or a receivable, settled by economic events. Not a catalog claim about definitions. Disjoint from core.Commitment (Commitment ⊓ Claim = ∅): a promise is not yet a right, and no type is both. A fulfilled or accepted commitment gives rise to claims (givesRiseTo); the relation is recorded on the claim as `arises_from`, because a commitment is not edited when a claim arises.",
  disjointWith: [Commitment],
  dependencies: [
    { artifactId: "core.value_types.entity", version: "0.2.0", kind: "entity" },
    { artifactId: "std.value_types.entity", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({
    amount: Norn.decimal(6, { currency: "currency" }),
    currency: Schema.Literals(ISO_4217),
    due_date: Norn.ref("iso8601.date"),
  }),
  links: [
    { id: "creditor", description: "The agent entitled to receive.", target: Agent, cardinality: { to: "one", from: "many", required: true } },
    { id: "debtor", description: "The agent obliged to give.", target: Agent, cardinality: { to: "one", from: "many", required: true } },
    { id: "arises_from", description: "The commitment that gave rise to the claim (givesRiseTo, seen from the claim).", target: Commitment, cardinality: { to: "one", from: "many" } },
  ],
  invariants: [
    {
      id: "positive_amount",
      message: "A claim amount must be strictly positive.",
      classification: "integrity",
      rule: CORE_CLAIM_POSITIVE_AMOUNT_RULE,
    },
  ],
})

export const Process = Norn.interfaceType({
  name: "core.Process", title: "Process", version: "0.1.0", role: "happening",
  properties: Schema.Struct({}),
})
export const Conversion = Norn.interfaceType({
  name: "core.Conversion", title: "Conversion", version: "0.1.0", role: "happening",
  extends: [Process], properties: Schema.Struct({}),
})
export const Exchange = Norn.interfaceType({
  name: "core.Exchange", title: "Exchange", version: "0.1.0", role: "happening",
  extends: [Process], properties: Schema.Struct({}),
})

export const HoldableResource = Norn.interfaceType({
  name: "core.HoldableResource",
  role: "thing",
  title: "Holdable resource",
  version: "0.2.0",
  description:
    "A conserved resource that supports open holds/escrows/reservations through inverse link `holds` and enforces core.law.escrow_non_negative at commit.",
  extends: [Resource],
  dependencies: [
    { artifactId: "core.Resource.interface", version: "0.2.0", kind: "entity" },
    { artifactId: "core.Hold.interface", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({}),
  links: [
    {
      id: "holds",
      description: "Holds placed against this resource (inverse of core.Hold.resource).",
      target: Hold,
      cardinality: { to: "many", from: "one" },
    },
  ],
})

export const ValuedEvent = Norn.interfaceType({
  name: "core.ValuedEvent",
  role: "happening",
  title: "Valued economic event",
  version: "0.2.0",
  description:
    "A posted economic event whose accounting legs are linked through inverse role `effects` and must net to zero in `valuation_currency` (core.law.value_conservation).",
  extends: [EconomicEvent],
  dependencies: [
    { artifactId: "core.EconomicEvent.interface", version: "0.2.0", kind: "entity" },
    { artifactId: "core.LedgerEffect.interface", version: "0.2.0", kind: "entity" },
    { artifactId: "core.value_types.entity", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({
    valuation_currency: Norn.ref("core.code"),
  }),
  links: [
    {
      id: "effects",
      description: "Signed ledger effects valuing this economic event (inverse of core.ValuedLedgerEffect.event).",
      target: "core.ValuedLedgerEffect",
      cardinality: { to: "many", from: "one" },
    },
  ],
})

export const ValuedLedgerEffect = Norn.interfaceType({
  name: "core.ValuedLedgerEffect",
  role: "happening",
  title: "Valued ledger effect",
  version: "0.2.0",
  description:
    "A signed ledger effect bound to a `core.ValuedEvent` whose currency must match the event's `valuation_currency` so `core.ValuedEvent.effects_balance` never nets unlike currencies.",
  extends: [LedgerEffect],
  dependencies: [
    { artifactId: "core.LedgerEffect.interface", version: "0.2.0", kind: "entity" },
    { artifactId: "core.ValuedEvent.interface", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({}),
  links: [
    {
      id: "event",
      description: "The valued economic event this ledger effect belongs to.",
      target: ValuedEvent,
      inverse: "effects",
      cardinality: { to: "one", from: "many", required: true },
    },
  ],
})

export const ReversibleEvent = Norn.interfaceType({
  name: "core.ReversibleEvent",
  role: "happening",
  title: "Reversible economic event",
  version: "0.2.0",
  description:
    "An economic event that tracks `is_reversal` explicitly and narrows `reverses` to `core.ReversibleEvent` so one-hop LAW-LINK-1 enforcement prevents reversing a reversal (core.law.correction_is_linked_reversal).",
  extends: [EconomicEvent],
  dependencies: [
    { artifactId: "core.EconomicEvent.interface", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({
    is_reversal: Schema.Boolean,
  }),
  links: [
    {
      id: "reverses",
      description: "The posted reversible event this event exactly reverses.",
      target: "core.ReversibleEvent",
      cardinality: { to: "one", from: "one" },
    },
  ],
})

const EventAction = Schema.Literals(["transfer_ownership", "transfer_custody", "consume", "produce"])
const EventFacts = Schema.Struct({
  quantity: Norn.ref("core.quantity"),
  action: EventAction,
  unit: Schema.NullOr(Schema.String),
  currency: Schema.NullOr(Schema.String),
})
const HoldMeasure = Schema.Struct({
  unit: Schema.NullOr(Schema.String),
  currency: Schema.NullOr(Schema.String),
  resource: Schema.Struct({
    unit: Schema.NullOr(Schema.String),
    currency: Schema.NullOr(Schema.String),
  }),
})
const EventReversal = Schema.Struct({ reverses: Schema.NullOr(EventFacts) })
const EventWithOriginal = Schema.Struct({
  quantity: Norn.ref("core.quantity"),
  action: EventAction,
  unit: Schema.NullOr(Schema.String),
  currency: Schema.NullOr(Schema.String),
  reverses: EventFacts,
})
const ReversibleFlag = Schema.Struct({ is_reversal: Schema.Boolean, reverses: Schema.NullOr(Schema.Struct({ is_reversal: Schema.Boolean })) })
const ReversibleWithOriginal = Schema.Struct({ is_reversal: Schema.Boolean, reverses: Schema.Struct({ is_reversal: Schema.Boolean }) })
const HoldableBalance = Schema.Struct({
  quantity: Norn.ref("core.quantity"),
  holds: Schema.Array(Schema.Struct({ status: Schema.Literals(["open", "released", "consumed", "expired"]), quantity: Norn.ref("core.quantity") })),
})
const ValuedEffects = Schema.Struct({ effects: Schema.Array(Schema.Struct({ amount: Norn.ref("core.money_amount") })) })
const ValuedLeg = Schema.Struct({ currency: Schema.String, event: Schema.Struct({ valuation_currency: Schema.String }) })
const ExchangeLegs = Schema.Struct({
  give_event: Schema.Struct({ action: EventAction }),
  take_event: Schema.Struct({ action: EventAction }),
  inside_agent: Schema.Struct({ display_name: Schema.String }),
  outside_agent: Schema.Struct({ display_name: Schema.String }),
})
const ConversionLegs = Schema.Struct({ input_event: Schema.Struct({ action: EventAction }), output_event: Schema.Struct({ action: EventAction }) })

export const HoldMeasureMatchesResource = Norn.law({
  id: "core.Hold.measure_matches_resource.law",
  title: "A hold's unit and currency match its target resource",
  version: "0.2.0",
  dependencies: [
    { artifactId: "core.Hold.interface", kind: "entity", version: "0.2.0", required: true },
    { artifactId: "core.Resource.interface", kind: "entity", version: "0.2.0", required: true },
  ],
  law: {
    lawVersion: "0.1",
    id: "core.Hold.measure_matches_resource",
    owner: "core",
    severity: "error",
    rationale: "A hold or reservation must carry the exact unit or currency of the resource balance it locks.",
    provenance: { source: "authoring_sdk", sourcePath: "registry/core/src/rea.ts" },
    subject: "core.Hold",
    scope: { root: { kind: "entity", id: "core.Hold" }, objectTypes: ["core.Hold"] },
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression: Norn.expression(HoldMeasure, self =>
        self.unit === self.resource.unit &&
        self.currency === self.resource.currency),
    },
  },
})

export const EconomicEventReversalMatchesOriginal = Norn.law({
  id: "core.EconomicEvent.reversal_matches_original.law",
  title: "A reversing economic event matches its original's quantity, measure, and action",
  version: "0.2.0",
  dependencies: [
    { artifactId: "core.EconomicEvent.interface", kind: "entity", version: "0.2.0", required: true },
  ],
  law: {
    lawVersion: "0.1",
    id: "core.EconomicEvent.reversal_matches_original",
    owner: "core",
    severity: "error",
    rationale:
      "1-hop LAW-LINK-1 reversal parity: a linked reversal matches the quantity, unit, currency, and action of the posted event it reverses (same-resource / per-account cancellation remains enforced by the kernel reversal primitive).",
    provenance: { source: "authoring_sdk", sourcePath: "registry/core/src/rea.ts" },
    subject: "core.EconomicEvent",
    scope: { root: { kind: "entity", id: "core.EconomicEvent" }, objectTypes: ["core.EconomicEvent"] },
    condition: Norn.expression(EventReversal, self => self.reverses !== null),
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression: Norn.expression(EventWithOriginal, self =>
        self.quantity === self.reverses.quantity &&
        self.unit === self.reverses.unit &&
        self.currency === self.reverses.currency &&
        self.action === self.reverses.action),
    },
  },
})

export const ReversibleEventNoDoubleReversal = Norn.law({
  id: "core.ReversibleEvent.no_reversal_of_reversal.law",
  title: "A linked reversal marks itself as a reversal and never reverses another reversal",
  version: "0.2.0",
  dependencies: [
    { artifactId: "core.ReversibleEvent.interface", kind: "entity", version: "0.2.0", required: true },
  ],
  law: {
    lawVersion: "0.1",
    id: "core.ReversibleEvent.no_reversal_of_reversal",
    owner: "core",
    severity: "error",
    rationale: "A linked reversal must carry `is_reversal == true` and may only reverse an original event (`self.reverses.is_reversal == false`).",
    provenance: { source: "authoring_sdk", sourcePath: "registry/core/src/rea.ts" },
    subject: "core.ReversibleEvent",
    scope: { root: { kind: "entity", id: "core.ReversibleEvent" }, objectTypes: ["core.ReversibleEvent"] },
    condition: Norn.expression(ReversibleFlag, self => self.reverses !== null),
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression: Norn.expression(ReversibleWithOriginal, self => self.is_reversal === true && self.reverses.is_reversal === false),
    },
  },
})

export const ReversibleEventFlagRequiresLink = Norn.law({
  id: "core.ReversibleEvent.reversal_flag_requires_link.law",
  title: "An event marked as a reversal must link to its original",
  version: "0.2.0",
  dependencies: [
    { artifactId: "core.ReversibleEvent.interface", kind: "entity", version: "0.2.0", required: true },
  ],
  law: {
    lawVersion: "0.1",
    id: "core.ReversibleEvent.reversal_flag_requires_link",
    owner: "core",
    severity: "error",
    rationale: "Setting `is_reversal == true` requires an explicit `reverses` link to the posted original event.",
    provenance: { source: "authoring_sdk", sourcePath: "registry/core/src/rea.ts" },
    subject: "core.ReversibleEvent",
    scope: { root: { kind: "entity", id: "core.ReversibleEvent" }, objectTypes: ["core.ReversibleEvent"] },
    condition: Norn.expression(ReversibleFlag, self => self.is_reversal === true),
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression: Norn.expression(ReversibleFlag, self => self.reverses !== null),
    },
  },
})

export const HoldableResourceOpenHoldsWithinQuantity = Norn.law({
  id: "core.HoldableResource.open_holds_within_quantity.law",
  title: "Open holds against a resource never exceed its available quantity",
  version: "0.2.0",
  dependencies: [
    { artifactId: "core.HoldableResource.interface", kind: "entity", version: "0.2.0", required: true },
    { artifactId: "core.Hold.interface", kind: "entity", version: "0.2.0", required: true },
  ],
  law: {
    lawVersion: "0.1",
    id: "core.HoldableResource.open_holds_within_quantity",
    owner: "core",
    severity: "error",
    rationale: "The sum of open hold quantities against a holdable resource may never exceed the resource's quantity (core.law.escrow_non_negative).",
    provenance: { source: "authoring_sdk", sourcePath: "registry/core/src/rea.ts" },
    subject: "core.HoldableResource",
    scope: { root: { kind: "entity", id: "core.HoldableResource" }, objectTypes: ["core.HoldableResource"] },
    condition: Norn.expression(HoldableBalance, self => self.holds.length > 0),
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression: Norn.expression(HoldableBalance, self => Norn.sum(self.holds.map(hold => hold.status === "open" ? hold.quantity : 0)) <= self.quantity),
    },
  },
})

export const ValuedEventEffectsBalance = Norn.law({
  id: "core.ValuedEvent.effects_balance.law",
  title: "Signed ledger effects valuing an economic event net to zero",
  version: "0.2.0",
  dependencies: [
    { artifactId: "core.ValuedEvent.interface", kind: "entity", version: "0.2.0", required: true },
    { artifactId: "core.ValuedLedgerEffect.interface", kind: "entity", version: "0.2.0", required: true },
  ],
  law: {
    lawVersion: "0.1",
    id: "core.ValuedEvent.effects_balance",
    owner: "core",
    severity: "error",
    rationale: "Every valued economic event whose ledger effects are posted together must balance to zero (core.law.value_conservation); per-leg currency uniformity is enforced by core.ValuedLedgerEffect.currency_matches_event.",
    provenance: { source: "authoring_sdk", sourcePath: "registry/core/src/rea.ts" },
    subject: "core.ValuedEvent",
    scope: { root: { kind: "entity", id: "core.ValuedEvent" }, objectTypes: ["core.ValuedEvent"] },
    condition: Norn.expression(ValuedEffects, self => self.effects.length > 0),
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression: Norn.expression(ValuedEffects, self => Norn.sum(self.effects.map(effect => effect.amount)) === 0),
    },
  },
})

export const ValuedLedgerEffectCurrencyMatchesEvent = Norn.law({
  id: "core.ValuedLedgerEffect.currency_matches_event.law",
  title: "A valued ledger effect carries the valuation currency of its economic event",
  version: "0.2.0",
  dependencies: [
    { artifactId: "core.ValuedLedgerEffect.interface", kind: "entity", version: "0.2.0", required: true },
    { artifactId: "core.ValuedEvent.interface", kind: "entity", version: "0.2.0", required: true },
  ],
  law: {
    lawVersion: "0.1",
    id: "core.ValuedLedgerEffect.currency_matches_event",
    owner: "core",
    severity: "error",
    rationale: "Every ledger leg of a valued economic event must use the event's declared valuation_currency so mixed currencies are never netted (core.law.value_conservation).",
    provenance: { source: "authoring_sdk", sourcePath: "registry/core/src/rea.ts" },
    subject: "core.ValuedLedgerEffect",
    scope: { root: { kind: "entity", id: "core.ValuedLedgerEffect" }, objectTypes: ["core.ValuedLedgerEffect"] },
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression: Norn.expression(ValuedLeg, self => self.currency === self.event.valuation_currency),
    },
  },
})

export const DualityExchange = Norn.interfaceType({
  name: "core.DualityExchange",
  role: "happening",
  title: "Duality-governed economic exchange",
  version: "0.1.0",
  description:
    "An REA exchange (#1237) pairing reciprocal give and take transfer events between an inside agent and an outside agent (duality + participation).",
  extends: [Exchange],
  dependencies: [
    { artifactId: "core.Exchange.interface", version: "0.1.0", kind: "entity" },
    { artifactId: "core.EconomicEvent.interface", version: "0.2.0", kind: "entity" },
    { artifactId: "core.Agent.interface", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({}),
  links: [
    {
      id: "give_event",
      description: "The decrement transfer event given in the exchange.",
      target: EconomicEvent,
      cardinality: { to: "one", from: "many", required: true },
    },
    {
      id: "take_event",
      description: "The reciprocal increment transfer event received in the exchange.",
      target: EconomicEvent,
      cardinality: { to: "one", from: "many", required: true },
    },
    {
      id: "inside_agent",
      description: "The inside economic agent participating in the exchange.",
      target: Agent,
      cardinality: { to: "one", from: "many", required: true },
    },
    {
      id: "outside_agent",
      description: "The outside counterparty economic agent participating in the exchange.",
      target: Agent,
      cardinality: { to: "one", from: "many", required: true },
    },
  ],
})

export const BalancedConversion = Norn.interfaceType({
  name: "core.BalancedConversion",
  role: "happening",
  title: "Input/output coupled economic conversion",
  version: "0.1.0",
  description:
    "An REA conversion (#1237, #90) coupling a consumed input economic event with a produced output economic event.",
  extends: [Conversion],
  dependencies: [
    { artifactId: "core.Conversion.interface", version: "0.1.0", kind: "entity" },
    { artifactId: "core.EconomicEvent.interface", version: "0.2.0", kind: "entity" },
  ],
  properties: Schema.Struct({}),
  links: [
    {
      id: "input_event",
      description: "Consumed economic event entering this conversion.",
      target: EconomicEvent,
      cardinality: { to: "one", from: "many", required: true },
    },
    {
      id: "output_event",
      description: "Produced economic event leaving this conversion.",
      target: EconomicEvent,
      cardinality: { to: "one", from: "many", required: true },
    },
  ],
})

export const DualityExchangeTransfers = Norn.law({
  id: "core.DualityExchange.duality_transfers.law",
  title: "An REA exchange pairs two transfer events, never consume/produce events",
  version: "0.1.0",
  dependencies: [
    { artifactId: "core.DualityExchange.interface", kind: "entity", version: "0.1.0", required: true },
    { artifactId: "core.EconomicEvent.interface", kind: "entity", version: "0.2.0", required: true },
  ],
  law: {
    lawVersion: "0.1",
    id: "core.DualityExchange.duality_transfers",
    owner: "core",
    severity: "error",
    rationale: "REA duality (#1237): an exchange pairs a reciprocal give transfer and take transfer, never consume or produce conversion events.",
    provenance: { source: "authoring_sdk", sourcePath: "registry/packs/rea/rea.ts" },
    subject: "core.DualityExchange",
    scope: { root: { kind: "entity", id: "core.DualityExchange" }, objectTypes: ["core.DualityExchange"] },
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression: Norn.expression(ExchangeLegs, self =>
        (self.give_event.action === "transfer_ownership" || self.give_event.action === "transfer_custody") &&
        (self.take_event.action === "transfer_ownership" || self.take_event.action === "transfer_custody")),
    },
  },
})

export const DualityExchangeParticipation = Norn.law({
  id: "core.DualityExchange.participation_agents.law",
  title: "An REA exchange requires both an inside and outside agent",
  version: "0.1.0",
  dependencies: [
    { artifactId: "core.DualityExchange.interface", kind: "entity", version: "0.1.0", required: true },
    { artifactId: "core.Agent.interface", kind: "entity", version: "0.2.0", required: true },
  ],
  law: {
    lawVersion: "0.1",
    id: "core.DualityExchange.participation_agents",
    owner: "core",
    severity: "error",
    rationale: "REA participation (#1237): every exchange links both an inside agent and an outside counterparty with non-empty identities.",
    provenance: { source: "authoring_sdk", sourcePath: "registry/packs/rea/rea.ts" },
    subject: "core.DualityExchange",
    scope: { root: { kind: "entity", id: "core.DualityExchange" }, objectTypes: ["core.DualityExchange"] },
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression: Norn.expression(ExchangeLegs, self => self.inside_agent.display_name !== self.outside_agent.display_name),
    },
  },
})

export const BalancedConversionCoupling = Norn.law({
  id: "core.BalancedConversion.inputs_and_outputs.law",
  title: "An REA conversion couples consumed inputs with produced outputs",
  version: "0.1.0",
  dependencies: [
    { artifactId: "core.BalancedConversion.interface", kind: "entity", version: "0.1.0", required: true },
    { artifactId: "core.EconomicEvent.interface", kind: "entity", version: "0.2.0", required: true },
  ],
  law: {
    lawVersion: "0.1",
    id: "core.BalancedConversion.inputs_and_outputs",
    owner: "core",
    severity: "error",
    rationale: "REA conversion coupling (#1237, #90): a conversion must pair at least one consume event with at least one produce event.",
    provenance: { source: "authoring_sdk", sourcePath: "registry/packs/rea/rea.ts" },
    subject: "core.BalancedConversion",
    scope: { root: { kind: "entity", id: "core.BalancedConversion" }, objectTypes: ["core.BalancedConversion"] },
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression: Norn.expression(ConversionLegs, self => self.input_event.action === "consume" && self.output_event.action === "produce"),
    },
  },
})
