import { E, Norn, T } from "@norn/authoring/v2"
import { business, Code, Key, Label, MissingValue, Name } from "./base.ts"

/** A person, company or system. What it is to someone else is a Role, never a second record. */
export const Party = Norn.object(business, {
  name: "Party",
  implements: ["core.Agent"],
  properties: {
    code: Code,
    display_name: Label,
    kind: T.enum(["person", "organization", "system"]),
    active: T.bool(),
  },
  unique: [["code"]],
})

const RoleKind = T.enum(["customer", "supplier", "employee", "carrier", "landlord", "brand", "owner", "tax_authority", "bank"])

/** What one party is to another over a period. */
export const Role = Norn.object(business, {
  name: "Role",
  implements: ["core.AgentRole"],
  properties: {
    code: Code,
    role: T.named("core.code", RoleKind),
    valid_from: T.option(T.named("iso8601.date", T.date())),
    valid_to: T.option(T.named("iso8601.date", T.date())),
  },
  links: { agent: T.link(Party, "one"), counterparty: T.link(Party, "one") },
  unique: [["code"]],
})

/** A shop, warehouse, workshop or office run by one party. */
export const Place = Norn.object(business, {
  name: "Place",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 160 }),
    kind: T.enum(["shop", "warehouse", "workshop", "office", "online"]),
    active: T.bool(),
  },
  links: { operator: T.link(Party, "one") },
  unique: [["code"]],
})

export const addParty = Norn.action(business, {
  id: "add_party",
  produces: { party: Party },
  input: { code: Key, display_name: Name, kind: Party.properties.kind },
  refusal: [MissingValue],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.code)), 0), E.eq(E.len(E.trim(ctx.input.display_name)), 0)), MissingValue)],
    write: { party: { code: ctx.input.code, display_name: ctx.input.display_name, kind: ctx.input.kind, active: true } },
  }),
})

export const RolePeriodWrong = Norn.refusal(business, { code: "role_period_wrong", status: "invalid", message: "The role ends before it starts." })
export const giveRole = Norn.action(business, {
  id: "give_role",
  pins: { agent: Party, counterparty: Party },
  produces: { role: Role },
  input: { code: Key, role: RoleKind, valid_from: T.date(), valid_to: T.option(T.date()) },
  refusal: [RolePeriodWrong],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.orElse(ctx.input.valid_to, ctx.input.valid_from) < ctx.input.valid_from, RolePeriodWrong)],
    write: { role: {
      agent: ctx.agent, counterparty: ctx.counterparty, code: ctx.input.code, role: ctx.input.role,
      valid_from: ctx.input.valid_from, valid_to: ctx.input.valid_to,
    } },
  }),
})

export const addPlace = Norn.action(business, {
  id: "add_place",
  pins: { operator: Party },
  produces: { place: Place },
  input: { code: Place.properties.code, label: Place.properties.label, kind: Place.properties.kind },
  refusal: [MissingValue],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.code)), 0), E.eq(E.len(E.trim(ctx.input.label)), 0)), MissingValue)],
    write: { place: { operator: ctx.operator, id: ctx.input.code, code: ctx.input.code, label: ctx.input.label, kind: ctx.input.kind, active: true } },
  }),
})
