import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, Inactive, Key, MissingValue, Name, Quantity, Unit, Valuation } from "./base.ts"
import { BookValue, Period } from "./books.ts"
import { Party, Place } from "./parties.ts"

const noWorth = E.dec("0.000000")
const cent = E.dec("0.01")
const Worth = T.decimal({
  scale: 2, lo: "0.00", hi: "1000000000.00",
  currencySource: { property: "currency_code" }, additivity: { kind: "semi_additive" },
})
const Meter = T.decimal({ scale: 3, lo: "0.000", hi: "1000000000.000" })

export const Equipment = Norn.object(business, {
  name: "Equipment",
  implements: ["core.Resource"],
  distinctFrom: [{ target: "business.Stock", reason: "Something the business uses for years, valued by what is left of its price." }],
  properties: {
    resource_code: Code,
    display_name: Name,
    serial_code: Key,
    serial_slot: Key,
    quantity: Quantity,
    unit: T.option(Unit),
    currency: T.option(T.named("core.code", T.currency())),
    currency_code: T.currency(),
    valuation_method: Valuation,
    price: Worth,
    worn: Worth,
    end_worth: Worth,
    life_months: T.int({ lo: 1, hi: 1200 }),
    months_done: T.int({ lo: 0, hi: 1200 }),
    last_period: Key,
    worn_until: T.date(),
    acquired_on: T.date(),
    insured_until: T.option(T.date()),
    meter: Meter,
    meter_unit: T.text({ maxBytes: 32 }),
    owner_code: Key,
    registered_by: Actor,
  },
  links: { owner: T.link(Party, "one"), custodian: T.link(Party, "one"), place: T.link(Place, "one") },
  unique: [["resource_code"], ["owner_code", "serial_code", "serial_slot"]],
  invariants: { not_overworn: row => row.worn + row.end_worth <= row.price },
  lifecycle: { states: ["in_use", "disposed"], initial: "in_use", endings: { disposed: "completed" } },
})

export const EquipmentGone = Norn.refusal(business, { code: "equipment_gone", status: "conflict", message: "This equipment was already disposed of." })
export const ValuesWrong = Norn.refusal(business, { code: "values_wrong", status: "invalid", message: "What it is worth at the end cannot be more than its price, and insurance cannot end before it was bought." })
export const FullyWorn = Norn.refusal(business, { code: "fully_worn", status: "precondition", message: "There is nothing left to write down, or this period is not one month, is done, closed or has not started." })

export const registerEquipment = Norn.action(business, {
  id: "register_equipment",
  pins: { owner: Party, custodian: Party, place: Place },
  produces: { equipment: Equipment },
  input: {
    code: Key, display_name: Name, serial_code: Key, currency: T.currency(), price: T.decimal({ scale: 2, lo: "0.01", hi: "1000000000.00" }), end_worth: T.decimal({ scale: 2, lo: "0.00", hi: "1000000000.00" }),
    life_months: Equipment.properties.life_months, acquired_on: T.date(), meter: Meter, meter_unit: Equipment.properties.meter_unit,
  },
  refusal: [MissingValue, Inactive, ValuesWrong],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.display_name)) === 0, MissingValue),
      Norn.refuseIf(!ctx.owner.active || !ctx.custodian.active || !ctx.place.active, Inactive),
      Norn.refuseIf(ctx.input.end_worth > ctx.input.price, ValuesWrong),
    ],
    write: { equipment: {
      owner: ctx.owner, custodian: ctx.custodian, place: ctx.place, resource_code: ctx.input.code, display_name: ctx.input.display_name, serial_code: ctx.input.serial_code, serial_slot: E.if(ctx.input.serial_code === "", ctx.input.code, ""),
      quantity: E.round(ctx.input.price, 6, "half_even"), unit: null, currency: ctx.input.currency, currency_code: ctx.input.currency, valuation_method: null, price: ctx.input.price, worn: E.dec("0.00"),
      end_worth: ctx.input.end_worth, life_months: ctx.input.life_months, months_done: 0, last_period: "", worn_until: ctx.input.acquired_on, acquired_on: ctx.input.acquired_on, insured_until: null, meter: ctx.input.meter,
      meter_unit: ctx.input.meter_unit, owner_code: ctx.owner.code, registered_by: ctx.actor.id, status: "in_use",
    } },
  }),
})

export const assignEquipment = Norn.action(business, {
  id: "assign_equipment",
  pins: { new_custodian: Party, new_place: Place, equipment: Equipment },
  refusal: [Inactive, EquipmentGone],
  decide: ctx => ({
    refuse: [Norn.refuseIf(!ctx.new_custodian.active || !ctx.new_place.active, Inactive), Norn.refuseIf(ctx.equipment.status !== "in_use", EquipmentGone)],
    write: { equipment: { custodian: ctx.new_custodian, place: ctx.new_place } },
  }),
})

export const MeterWentBack = Norn.refusal(business, { code: "meter_went_back", status: "precondition", message: "A meter does not run backwards." })
export const readMeter = Norn.action(business, {
  id: "read_meter",
  pins: { equipment: Equipment },
  input: { meter: Meter },
  refusal: [EquipmentGone, MeterWentBack],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.equipment.status !== "in_use", EquipmentGone), Norn.refuseIf(ctx.input.meter < ctx.equipment.meter, MeterWentBack)],
    write: { equipment: { meter: ctx.input.meter } },
  }),
})

export const writeDownMonth = Norn.action(business, {
  id: "write_down_month",
  pins: { equipment: Equipment, period: Period },
  produces: { value: BookValue },
  input: { code: Key },
  refusal: [MissingValue, EquipmentGone, FullyWorn],
  decide: ctx => {
    const left = E.max(ctx.equipment.price - ctx.equipment.end_worth - ctx.equipment.worn, E.dec("0.00"))
    const share = E.if(ctx.equipment.months_done + 1 >= ctx.equipment.life_months, left,
      E.min(left, E.max(E.div(ctx.equipment.price - ctx.equipment.end_worth, ctx.equipment.life_months, { scale: 2, rounding: "half_even" }), cent)))
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(ctx.equipment.status !== "in_use", EquipmentGone),
        Norn.refuseIf(left === E.dec("0.00") || ctx.equipment.months_done >= 1200 || ctx.period.closed || ctx.period.owner_code !== ctx.equipment.owner_code || E.dateAddMonths(ctx.period.first_day, 1, "clamp") !== E.addDays(ctx.period.last_day, 1) || (ctx.equipment.months_done > 0 && ctx.period.first_day <= ctx.equipment.worn_until) ||
          ctx.period.starts_at > ctx.now || ctx.period.last_day < ctx.equipment.acquired_on, FullyWorn),
      ],
      write: {
        equipment: { worn: ctx.equipment.worn + share, quantity: E.max(ctx.equipment.quantity - share, noWorth), months_done: E.min(ctx.equipment.months_done + 1, 1200), last_period: ctx.period.code, worn_until: ctx.period.last_day },
        value: {
          observation_id: ctx.input.code, source_system: "equipment", source_record: ctx.input.code, occurred_at: ctx.period.starts_at, observed_at: ctx.now, observable_property: "worn", payload_digest: ctx.period.code,
          amount: E.round(share, 6, "half_even"), currency_code: ctx.equipment.currency_code, stated_by: ctx.actor.id, owner_code: ctx.equipment.owner_code, item_code: ctx.equipment.resource_code,
          provider_code: ctx.equipment.owner_code, receiver_code: ctx.equipment.owner_code, action: "consume", is_reversal: false, reverses_code: "", event: "equipment_worn",
        },
      },
    }
  },
})

export const disposeEquipment = Norn.action(business, {
  id: "dispose_equipment",
  pins: { equipment: Equipment },
  produces: { worn_part: BookValue, left_part: BookValue },
  input: { code: Key, reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, EquipmentGone],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.reason)) === 0, MissingValue), Norn.refuseIf(ctx.equipment.status !== "in_use", EquipmentGone)],
    write: {
      equipment: { status: "disposed", quantity: noWorth, serial_slot: ctx.equipment.resource_code },
      worn_part: {
        observation_id: ctx.input.code, source_system: "equipment", source_record: ctx.input.code, occurred_at: ctx.now, observed_at: ctx.now, observable_property: "worn", payload_digest: ctx.equipment.resource_code,
        amount: E.round(ctx.equipment.worn, 6, "half_even"), currency_code: ctx.equipment.currency_code, stated_by: ctx.actor.id, owner_code: ctx.equipment.owner_code, item_code: ctx.equipment.resource_code,
        provider_code: ctx.equipment.owner_code, receiver_code: ctx.equipment.owner_code, action: "consume", is_reversal: false, reverses_code: "", event: "equipment_written_down",
      },
      left_part: {
        observation_id: ctx.input.code, source_system: "equipment", source_record: ctx.input.code, occurred_at: ctx.now, observed_at: ctx.now, observable_property: "left", payload_digest: ctx.equipment.resource_code,
        amount: E.max(E.round(ctx.equipment.price - ctx.equipment.worn, 6, "half_even"), noWorth), currency_code: ctx.equipment.currency_code, stated_by: ctx.actor.id, owner_code: ctx.equipment.owner_code, item_code: ctx.equipment.resource_code,
        provider_code: ctx.equipment.owner_code, receiver_code: ctx.equipment.owner_code, action: "consume", is_reversal: false, reverses_code: "", event: "equipment_disposed",
      },
    },
  }),
})

export const Upkeep = Norn.object(business, {
  name: "Upkeep",
  implements: ["core.Process"],
  properties: {
    code: Code,
    equipment_code: Key,
    task: Name,
    due_on: T.date(),
    due_meter: T.option(Meter),
    phase: T.enum(["planned", "done", "skipped"]),
    done_at: T.option(T.instant()),
    done_meter: T.option(Meter),
    note: T.text({ maxBytes: 240 }),
    planned_by: Actor,
    done_by: T.option(Actor),
  },
  links: { equipment: T.link(Equipment, "one") },
  unique: [["code"]],
})
export const UpkeepClosed = Norn.refusal(business, { code: "upkeep_closed", status: "conflict", message: "This upkeep was already done or skipped." })
export const planUpkeep = Norn.action(business, {
  id: "plan_upkeep",
  pins: { equipment: Equipment },
  produces: { upkeep: Upkeep },
  input: { code: Key, task: Name, due_on: T.date(), due_meter: T.option(Meter) },
  refusal: [MissingValue, EquipmentGone],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.task)) === 0, MissingValue), Norn.refuseIf(ctx.equipment.status !== "in_use", EquipmentGone)],
    write: { upkeep: {
      equipment: ctx.equipment, code: ctx.input.code, equipment_code: ctx.equipment.resource_code, task: ctx.input.task, due_on: ctx.input.due_on, due_meter: ctx.input.due_meter, phase: "planned",
      done_at: null, done_meter: null, note: "", planned_by: ctx.actor.id, done_by: null,
    } },
  }),
})
export const finishUpkeep = Norn.action(business, {
  id: "finish_upkeep",
  pins: { upkeep: Upkeep, equipment: Equipment },
  input: { meter: Meter, note: Upkeep.properties.note },
  refusal: [UpkeepClosed, EquipmentGone, MeterWentBack],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.upkeep.phase !== "planned", UpkeepClosed),
      Norn.refuseIf(ctx.equipment.status !== "in_use", EquipmentGone),
      Norn.refuseIf(ctx.input.meter < ctx.equipment.meter, MeterWentBack),
    ],
    write: { upkeep: { phase: "done", done_at: ctx.now, done_meter: ctx.input.meter, done_by: ctx.actor.id, note: ctx.input.note }, equipment: { meter: ctx.input.meter } },
  }),
})
export const skipUpkeep = Norn.action(business, {
  id: "skip_upkeep",
  pins: { upkeep: Upkeep },
  input: { note: Upkeep.properties.note },
  refusal: [MissingValue, UpkeepClosed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.note)) === 0, MissingValue), Norn.refuseIf(ctx.upkeep.phase !== "planned", UpkeepClosed)],
    write: { upkeep: { phase: "skipped", note: ctx.input.note } },
  }),
})

export const insureEquipment = Norn.action(business, {
  id: "insure_equipment",
  pins: { equipment: Equipment },
  input: { insured_until: T.date() },
  refusal: [EquipmentGone, ValuesWrong],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.equipment.status !== "in_use", EquipmentGone), Norn.refuseIf(ctx.input.insured_until < ctx.equipment.acquired_on, ValuesWrong)],
    write: { equipment: { insured_until: ctx.input.insured_until } },
  }),
})
