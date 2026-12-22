import { Agg, E, Norn, T } from "@norn/authoring/v2"

export const garden = Norn.domain({
  namespace: "garden",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "garden.garden_reader",
  timezone: "UTC",
})

const contact = "garden.contact"
export const gardenReader = Norn.access(garden, {
  id: "garden_reader",
  roles: ["garden_grower", "garden_coordinator"],
  reveal: { garden_coordinator: [contact] },
})

const currencySource = { property: "currency" }
const Text = T.text({ maxBytes: 120 })
const Person = T.text({ maxBytes: 256 })
const Entered = T.decimal({ scale: 2, lo: "0.00", hi: "100000.00" })
const EnteredTotal = T.decimal({ scale: 2, lo: "0.00", hi: "100000000.00" })
const Unit = T.decimal({ scale: 2, lo: "0.00", hi: "100000.00", currencySource })
const Total = T.decimal({ scale: 2, lo: "0.00", hi: "100000000.00", currencySource, additivity: { kind: "additive" } })
const Beds = T.int({ lo: 0, hi: 1000 })
const Revision = T.int({ lo: 1, hi: 1000000 })
const Stage = T.enum(["draft", "pending", "agreed", "declined"])
const Day = T.int({ lo: 0, hi: 60000 })
const Helpers = T.int({ lo: 0, hi: 60 })
const Position = T.int({ lo: 0, hi: 100 })
const Change = T.int({ lo: -10000, hi: 10000 })
const Name = T.text({ maxBytes: 64 })

export const Grower = Norn.object(garden, {
  name: "Grower",
  implements: ["core.Agent"],
  properties: {
    id: Name, display_name: T.named("core.display_name", Name), kind: T.enum(["organization"]),
    phone: T.protected(contact, T.text({ maxBytes: 32 })), currency: T.currency(), agreed_cost: Total,
  },
})

export const Planting = Norn.object(garden, {
  name: "Planting",
  implements: ["core.Process"],
  properties: {
    reference: Name, grower: Name, grower_ref: Name, crop: Text, beds: Beds, bed_cost: Unit, currency: T.currency(), total_cost: Total,
    stage: Stage, revision: Revision, created_by: Person, updated_by: Person, updated_at: T.instant(), decided_by: T.option(Person),
  },
  links: { grower_record: T.link(Grower, "one") },
  unique: [["reference"]],
  invariants: {
    total_is_beds_times_cost: row => row.total_cost === E.mul(row.bed_cost, row.beds),
    decided_by_someone_else: row => E.orElse(row.decided_by, "") !== row.created_by,
  },
})

export const PlantingStep = Norn.object(garden, {
  name: "PlantingStep",
  implements: ["core.Process"],
  properties: { planting_ref: Name, revision: Revision, step: T.enum(["create", "edit", "submit", "agree", "decline"]), to_stage: Stage, actor_id: Person, occurred_at: T.instant() },
  links: { planting: T.link(Planting, "one") },
  unique: [["planting_ref", "revision"]],
})

export const NameMissing = Norn.refusal(garden, { code: "name_missing", status: "invalid" })
export const NoBeds = Norn.refusal(garden, { code: "no_beds", status: "precondition" })
export const OverLimit = Norn.refusal(garden, { code: "over_limit", status: "precondition" })
export const OtherCurrency = Norn.refusal(garden, { code: "other_currency", status: "precondition" })
export const OtherGrower = Norn.refusal(garden, { code: "other_grower", status: "precondition" })
export const StaleRevision = Norn.refusal(garden, { code: "stale_revision", status: "conflict" })
export const WrongStage = Norn.refusal(garden, { code: "wrong_stage", status: "conflict" })
export const SamePerson = Norn.refusal(garden, { code: "same_person", status: "permission" })
export const OverAvailable = Norn.refusal(garden, { code: "over_available", status: "precondition" })
export const PlanLocked = Norn.refusal(garden, { code: "plan_locked", status: "conflict" })
export const OtherPlan = Norn.refusal(garden, { code: "other_plan", status: "invalid" })
export const OutOfRange = Norn.refusal(garden, { code: "out_of_range", status: "precondition" })
export const WrongForecast = Norn.refusal(garden, { code: "wrong_forecast", status: "conflict" })

const growers = "garden.garden_work"

export const addGrower = Norn.action(garden, {
  id: "add_grower",
  access: "garden.garden_review",
  produces: { grower: Grower },
  input: { id: Name, display_name: Name, phone: Grower.properties.phone, currency: T.currency() },
  refusal: [NameMissing],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.trim(ctx.input.id) === "" || E.trim(ctx.input.display_name) === "", NameMissing)],
    write: { grower: { id: ctx.input.id, display_name: ctx.input.display_name, kind: "organization", phone: ctx.input.phone, currency: ctx.input.currency, agreed_cost: E.dec("0.00") } },
  }),
})

export const newPlanting = Norn.action(garden, {
  id: "new_planting",
  access: growers,
  pins: { grower: Grower },
  produces: { planting: Planting, step: PlantingStep },
  input: { reference: Name, crop: Text, beds: Beds, bed_cost: Entered, currency: T.currency() },
  refusal: [NameMissing, NoBeds, OtherCurrency, OverLimit],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.trim(ctx.input.reference) === "" || E.trim(ctx.input.crop) === "", NameMissing),
      Norn.refuseIf(ctx.input.beds <= 0, NoBeds),
      Norn.refuseIf(ctx.input.currency !== ctx.grower.currency, OtherCurrency),
      Norn.refuseIf(E.gt(E.mul(ctx.input.bed_cost, ctx.input.beds), E.dec("2000.00")), OverLimit),
    ],
    write: {
      planting: {
        reference: ctx.input.reference, grower: ctx.grower.display_name, grower_ref: ctx.grower.id, grower_record: ctx.grower, crop: ctx.input.crop, beds: ctx.input.beds,
        bed_cost: ctx.input.bed_cost, currency: ctx.input.currency, total_cost: E.mul(ctx.input.bed_cost, ctx.input.beds), stage: "draft", revision: 1,
        created_by: ctx.actor.id, updated_by: ctx.actor.id, updated_at: ctx.now,
      },
      step: { planting: ctx.input.reference, planting_ref: ctx.input.reference, revision: 1, step: "create", to_stage: "draft", actor_id: ctx.actor.id, occurred_at: ctx.now },
    },
  }),
})

export const editPlanting = Norn.action(garden, {
  id: "edit_planting",
  access: growers,
  pins: { planting: Planting },
  produces: { step: PlantingStep },
  input: { previous: Revision, crop: Text, beds: Beds, bed_cost: Entered },
  refusal: [StaleRevision, WrongStage, NameMissing, NoBeds, OverLimit],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.planting.revision !== ctx.input.previous, StaleRevision),
      Norn.refuseIf(ctx.planting.stage !== "draft", WrongStage),
      Norn.refuseIf(E.trim(ctx.input.crop) === "", NameMissing),
      Norn.refuseIf(ctx.input.beds <= 0, NoBeds),
      Norn.refuseIf(E.gt(E.mul(ctx.input.bed_cost, ctx.input.beds), E.dec("2000.00")), OverLimit),
    ],
    write: {
      planting: { crop: ctx.input.crop, beds: ctx.input.beds, bed_cost: ctx.input.bed_cost, total_cost: E.mul(ctx.input.bed_cost, ctx.input.beds), revision: ctx.planting.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now },
      step: { planting: ctx.planting, planting_ref: ctx.planting.reference, revision: ctx.planting.revision + 1, step: "edit", to_stage: "draft", actor_id: ctx.actor.id, occurred_at: ctx.now },
    },
  }),
})

export const submitPlanting = Norn.action(garden, {
  id: "submit_planting",
  access: growers,
  pins: { planting: Planting },
  produces: { step: PlantingStep },
  input: { previous: Revision },
  refusal: [StaleRevision, WrongStage],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.planting.revision !== ctx.input.previous, StaleRevision),
      Norn.refuseIf(ctx.planting.stage !== "draft", WrongStage),
    ],
    write: {
      planting: { stage: "pending", revision: ctx.planting.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now },
      step: { planting: ctx.planting, planting_ref: ctx.planting.reference, revision: ctx.planting.revision + 1, step: "submit", to_stage: "pending", actor_id: ctx.actor.id, occurred_at: ctx.now },
    },
  }),
})

export const agreePlanting = Norn.action(garden, {
  id: "agree_planting",
  access: "garden.garden_review",
  pins: { planting: Planting, grower: Grower },
  produces: { step: PlantingStep },
  input: { previous: Revision },
  refusal: [StaleRevision, WrongStage, OtherGrower, SamePerson],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.planting.revision !== ctx.input.previous, StaleRevision),
      Norn.refuseIf(ctx.planting.stage !== "pending", WrongStage),
      Norn.refuseIf(ctx.planting.grower_ref !== ctx.grower.id || ctx.planting.currency !== ctx.grower.currency, OtherGrower),
      Norn.refuseIf(ctx.actor.id === ctx.planting.created_by || ctx.actor.id === ctx.planting.updated_by, SamePerson),
    ],
    write: {
      planting: { stage: "agreed", revision: ctx.planting.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now, decided_by: ctx.actor.id },
      grower: { agreed_cost: E.add(ctx.grower.agreed_cost, ctx.planting.total_cost) },
      step: { planting: ctx.planting, planting_ref: ctx.planting.reference, revision: ctx.planting.revision + 1, step: "agree", to_stage: "agreed", actor_id: ctx.actor.id, occurred_at: ctx.now },
    },
  }),
})

export const declinePlanting = Norn.action(garden, {
  id: "decline_planting",
  access: "garden.garden_review",
  pins: { planting: Planting },
  produces: { step: PlantingStep },
  input: { previous: Revision },
  refusal: [StaleRevision, WrongStage, SamePerson],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.planting.revision !== ctx.input.previous, StaleRevision),
      Norn.refuseIf(ctx.planting.stage !== "pending", WrongStage),
      Norn.refuseIf(ctx.actor.id === ctx.planting.created_by || ctx.actor.id === ctx.planting.updated_by, SamePerson),
    ],
    write: {
      planting: { stage: "declined", revision: ctx.planting.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now, decided_by: ctx.actor.id },
      step: { planting: ctx.planting, planting_ref: ctx.planting.reference, revision: ctx.planting.revision + 1, step: "decline", to_stage: "declined", actor_id: ctx.actor.id, occurred_at: ctx.now },
    },
  }),
})

export const GardenVisit = Norn.object(garden, {
  name: "GardenVisit",
  implements: ["core.Process"],
  properties: { reference: Name, day: Day },
  unique: [["reference"]],
})

export const HelperDay = Norn.object(garden, {
  name: "HelperDay",
  implements: ["core.Process"],
  properties: { date: T.date(), day: Day, planned: Helpers, available: Helpers },
  unique: [["day"], ["date"]],
  invariants: { within_available: row => row.planned <= row.available },
})

export const HelperRate = Norn.object(garden, {
  name: "HelperRate",
  implements: ["core.Process"],
  properties: { site: Name, visits_per_helper: T.int({ lo: 1, hi: 1000 }), currency: T.currency(), helper_cost: Total, change_cost: Total },
  unique: [["site"]],
})

export const recordVisit = Norn.action(garden, {
  id: "record_visit",
  access: growers,
  produces: { visit: GardenVisit },
  input: { reference: Name, day: Day },
  refusal: [NameMissing],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.trim(ctx.input.reference) === "", NameMissing)],
    write: { visit: { reference: ctx.input.reference, day: ctx.input.day } },
  }),
})

export const openDay = Norn.action(garden, {
  id: "open_day",
  access: growers,
  produces: { day: HelperDay },
  input: { date: T.date(), day: Day, planned: Helpers, available: Helpers },
  refusal: [OverAvailable],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.input.planned > ctx.input.available, OverAvailable)],
    write: { day: { date: ctx.input.date, day: ctx.input.day, planned: ctx.input.planned, available: ctx.input.available } },
  }),
})

export const setHelpers = Norn.action(garden, {
  id: "set_helpers",
  access: growers,
  pins: { day: HelperDay },
  input: { planned: Helpers },
  refusal: [OverAvailable],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.input.planned > ctx.day.available, OverAvailable)],
    write: { day: { planned: ctx.input.planned } },
  }),
})

export const setRate = Norn.action(garden, {
  id: "set_rate",
  access: growers,
  produces: { rate: HelperRate },
  input: { site: Name, visits_per_helper: HelperRate.properties.visits_per_helper, currency: T.currency(), helper_cost: EnteredTotal, change_cost: EnteredTotal },
  refusal: [NameMissing],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.trim(ctx.input.site) === "", NameMissing)],
    write: { rate: { site: ctx.input.site, visits_per_helper: ctx.input.visits_per_helper, currency: ctx.input.currency, helper_cost: ctx.input.helper_cost, change_cost: ctx.input.change_cost } },
  }),
})

export const visitsByDay = Norn.view(garden, {
  id: "visits_by_day",
  from: GardenVisit,
  groupBy: ["day"],
  select: { day: visit => visit.day, visits: Agg.count() },
  orderBy: [{ column: "day", direction: "desc" }],
  limit: { default: 100, max: 100 },
})

export const SeasonLine = Norn.object(garden, {
  name: "SeasonLine",
  implements: ["core.Process"],
  properties: { line: Name, label: Name, position: Position, income: T.bool(), month: T.date(), currency: T.currency(), budget: Total, closed: T.bool(), actual: Total },
  unique: [["line", "month"]],
  invariants: { open_months_have_no_actual: row => row.closed || row.actual === E.dec("0.00") },
})

export const SeasonPlan = Norn.object(garden, {
  name: "SeasonPlan",
  implements: ["core.Process"],
  properties: { name: Name, position: Position, stage: T.text({ maxBytes: 16 }), locked: T.bool(), changed_by: Person, changed_at: T.instant() },
  unique: [["name"]],
  invariants: {
    known_stage: row => row.stage === "draft" || row.stage === "sent" || row.stage === "approved",
    sent_plans_are_locked: row => row.stage === "draft" || row.locked,
  },
})

export const SeasonAssumption = Norn.object(garden, {
  name: "SeasonAssumption",
  implements: ["core.Process"],
  properties: { version: Name, line: Name, currency: T.currency(), base: Total, change: Change, low: Change, high: Change, forecast: Total },
  unique: [["version", "line"]],
  invariants: {
    change_in_range: row => row.low <= row.change && row.change <= row.high,
    forecast_is_calculated: row =>
      (row.forecast * 10000 - row.base * (row.change + 10000)) * 2 <= E.dec("100.00") &&
      (row.base * (row.change + 10000) - row.forecast * 10000) * 2 < E.dec("100.00"),
  },
})

export const SeasonNote = Norn.object(garden, {
  name: "SeasonNote",
  implements: ["core.Process"],
  properties: { version: Name, text: T.text({ maxBytes: 600 }), by: Person, at: T.instant() },
})

export const openLine = Norn.action(garden, {
  id: "open_line",
  access: growers,
  produces: { row: SeasonLine },
  input: { line: Name, label: Name, position: Position, income: T.bool(), month: T.date(), currency: T.currency(), budget: EnteredTotal, closed: T.bool(), actual: EnteredTotal },
  refusal: [NameMissing],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.trim(ctx.input.line) === "" || E.trim(ctx.input.label) === "", NameMissing)],
    write: { row: {
      line: ctx.input.line, label: ctx.input.label, position: ctx.input.position, income: ctx.input.income, month: ctx.input.month,
      currency: ctx.input.currency, budget: ctx.input.budget, closed: ctx.input.closed, actual: ctx.input.actual,
    } },
  }),
})

export const openPlan = Norn.action(garden, {
  id: "open_plan",
  access: growers,
  produces: { plan: SeasonPlan },
  input: { name: Name, position: Position },
  refusal: [NameMissing],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.trim(ctx.input.name) === "", NameMissing)],
    write: { plan: { name: ctx.input.name, position: ctx.input.position, stage: "draft", locked: false, changed_by: ctx.actor.id, changed_at: ctx.now } },
  }),
})

export const openAssumption = Norn.action(garden, {
  id: "open_assumption",
  access: growers,
  pins: { plan: SeasonPlan },
  produces: { assumption: SeasonAssumption },
  input: { line: Name, currency: T.currency(), base: EnteredTotal, low: Change, high: Change, change: Change, forecast: EnteredTotal },
  refusal: [NameMissing, PlanLocked],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.trim(ctx.input.line) === "", NameMissing), Norn.refuseIf(ctx.plan.locked, PlanLocked)],
    write: { assumption: {
      version: ctx.plan.name, line: ctx.input.line, currency: ctx.input.currency, base: ctx.input.base, low: ctx.input.low, high: ctx.input.high,
      change: ctx.input.change, forecast: ctx.input.forecast,
    } },
  }),
})

export const setAssumption = Norn.action(garden, {
  id: "set_assumption",
  access: growers,
  pins: { assumption: SeasonAssumption, plan: SeasonPlan },
  input: { change: Change, forecast: EnteredTotal },
  refusal: [PlanLocked, OtherPlan, OutOfRange, WrongForecast],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.plan.locked, PlanLocked),
      Norn.refuseIf(ctx.assumption.version !== ctx.plan.name, OtherPlan),
      Norn.refuseIf(ctx.input.change < ctx.assumption.low || ctx.input.change > ctx.assumption.high, OutOfRange),
      Norn.refuseIf((ctx.input.forecast * 10000 - ctx.assumption.base * (ctx.input.change + 10000)) * 2 > E.dec("100.00") ||
        (ctx.assumption.base * (ctx.input.change + 10000) - ctx.input.forecast * 10000) * 2 >= E.dec("100.00"), WrongForecast),
    ],
    write: { assumption: { change: ctx.input.change, forecast: ctx.input.forecast }, plan: { changed_by: ctx.actor.id, changed_at: ctx.now } },
  }),
})

export const lockPlan = Norn.action(garden, {
  id: "lock_plan",
  access: growers,
  pins: { plan: SeasonPlan },
  refusal: [WrongStage],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.plan.stage !== "draft" || ctx.plan.locked, WrongStage)],
    write: { plan: { locked: true, changed_at: ctx.now } },
  }),
})

export const unlockPlan = Norn.action(garden, {
  id: "unlock_plan",
  access: growers,
  pins: { plan: SeasonPlan },
  refusal: [WrongStage],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.plan.stage !== "draft" || !ctx.plan.locked, WrongStage)],
    write: { plan: { locked: false, changed_at: ctx.now } },
  }),
})

export const sendPlan = Norn.action(garden, {
  id: "send_plan",
  access: growers,
  pins: { plan: SeasonPlan },
  refusal: [WrongStage],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.plan.stage !== "draft", WrongStage)],
    write: { plan: { stage: "sent", locked: true, changed_by: ctx.actor.id, changed_at: ctx.now } },
  }),
})

export const approvePlan = Norn.action(garden, {
  id: "approve_plan",
  access: "garden.garden_review",
  pins: { plan: SeasonPlan },
  refusal: [WrongStage, SamePerson],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.plan.stage !== "sent", WrongStage), Norn.refuseIf(ctx.plan.changed_by === ctx.actor.id, SamePerson)],
    write: { plan: { stage: "approved", changed_at: ctx.now } },
  }),
})

export const returnPlan = Norn.action(garden, {
  id: "return_plan",
  access: "garden.garden_review",
  pins: { plan: SeasonPlan },
  refusal: [WrongStage],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.plan.stage !== "sent", WrongStage)],
    write: { plan: { stage: "draft", locked: false, changed_at: ctx.now } },
  }),
})

export const addNote = Norn.action(garden, {
  id: "add_note",
  access: "garden.garden_notes",
  pins: { plan: SeasonPlan },
  produces: { note: SeasonNote },
  input: { text: SeasonNote.properties.text },
  refusal: [NameMissing],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.trim(ctx.input.text) === "", NameMissing)],
    write: { note: { version: ctx.plan.name, text: ctx.input.text, by: ctx.actor.id, at: ctx.now } },
  }),
})

export const gardenWork = Norn.access(garden, {
  id: "garden_work",
  grants: { garden_grower: [
    newPlanting, editPlanting, submitPlanting, recordVisit, openDay, setHelpers, setRate, openLine, openPlan, openAssumption, setAssumption, lockPlan, unlockPlan, sendPlan,
  ] },
})

export const gardenReview = Norn.access(garden, {
  id: "garden_review",
  grants: { garden_coordinator: [addGrower, agreePlanting, declinePlanting, approvePlan, returnPlan] },
})

export const gardenNotes = Norn.access(garden, {
  id: "garden_notes",
  grants: { garden_grower: [addNote], garden_coordinator: [addNote] },
})
