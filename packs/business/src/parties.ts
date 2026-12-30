import { E, Norn, T } from "@norn/authoring/v2"
import { business, Code, contact, Inactive, Key, Label, MissingValue, Name } from "./base.ts"

export const Party = Norn.object(business, {
  name: "Party",
  implements: ["core.Agent"],
  properties: {
    code: Code,
    display_name: Label,
    kind: T.enum(["person", "organization", "system"]),
    active: T.bool(),
    keeps_books: T.bool(),
    keeps_ledger: T.bool(),
  },
  unique: [["code"]],
})

const RoleKind = T.enum(["customer", "supplier", "employee", "carrier", "landlord", "brand", "owner", "tax_authority", "bank"])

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
    write: { party: { code: ctx.input.code, display_name: ctx.input.display_name, kind: ctx.input.kind, active: true, keeps_books: false, keeps_ledger: false } },
  }),
})

export const RolePeriodWrong = Norn.refusal(business, { code: "role_period_wrong", status: "invalid", message: "The role ends before it starts." })
export const giveRole = Norn.action(business, {
  id: "give_role",
  pins: { agent: Party, counterparty: Party },
  produces: { role: Role },
  input: { code: Key, role: RoleKind, valid_from: T.date(), valid_to: T.option(T.date()) },
  refusal: [MissingValue, Inactive, RolePeriodWrong],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(!ctx.agent.active || !ctx.counterparty.active || ctx.agent.code === ctx.counterparty.code, Inactive),
      Norn.refuseIf(E.orElse(ctx.input.valid_to, ctx.input.valid_from) < ctx.input.valid_from, RolePeriodWrong)],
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
  refusal: [MissingValue, Inactive],
  decide: ctx => ({
    refuse: [Norn.refuseIf(!ctx.operator.active, Inactive), Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.code)), 0), E.eq(E.len(E.trim(ctx.input.label)), 0)), MissingValue)],
    write: { place: { operator: ctx.operator, id: ctx.input.code, code: ctx.input.code, label: ctx.input.label, kind: ctx.input.kind, active: true } },
  }),
})

export const endRole = Norn.action(business, {
  id: "end_role",
  pins: { role: Role },
  input: { valid_to: T.date() },
  refusal: [RolePeriodWrong],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.input.valid_to < E.orElse(ctx.role.valid_from, ctx.input.valid_to) || ctx.input.valid_to > E.orElse(ctx.role.valid_to, ctx.input.valid_to), RolePeriodWrong)],
    write: { role: { valid_to: ctx.input.valid_to } },
  }),
})

export const StillActive = Norn.refusal(business, { code: "still_active", status: "conflict", message: "This record is already in use." })
export const reactivateParty = Norn.action(business, {
  id: "reactivate_party",
  pins: { party: Party },
  refusal: [StillActive],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.party.active, StillActive)],
    write: { party: { active: true } },
  }),
})

export const retireParty = Norn.action(business, {
  id: "retire_party",
  pins: { party: Party },
  refusal: [Inactive],
  decide: ctx => ({
    refuse: [Norn.refuseIf(!ctx.party.active, Inactive)],
    write: { party: { active: false } },
  }),
})

const Channel = T.enum(["phone", "email", "address", "messaging", "web"])
const Purpose = T.enum(["general", "billing", "delivery", "emergency"])

export const ContactPoint = Norn.object(business, {
  name: "ContactPoint",
  implements: ["canon.Catalog"],
  distinctFrom: [{ target: "business.Place", reason: "How to reach someone, not a location the business runs." }],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 160 }),
    party_code: Key,
    channel: Channel,
    purpose: Purpose,
    value: T.protected(contact, T.text({ maxBytes: 480 })),
    country: T.text({ maxBytes: 2 }),
    active: T.bool(),
  },
  links: { party: T.link(Party, "one") },
  unique: [["code"]],
})

export const addContact = Norn.action(business, {
  id: "add_contact",
  pins: { party: Party },
  produces: { contact_point: ContactPoint },
  input: { code: Key, label: Name, channel: Channel, purpose: Purpose, value: T.text({ maxBytes: 480 }), country: T.text({ maxBytes: 2 }) },
  refusal: [MissingValue, Inactive],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.value)) === 0 || (ctx.input.channel === "address" && E.len(ctx.input.country) !== 2), MissingValue),
      Norn.refuseIf(!ctx.party.active, Inactive),
    ],
    write: { contact_point: {
      party: ctx.party, id: ctx.input.code, code: ctx.input.code, label: ctx.input.label, party_code: ctx.party.code, channel: ctx.input.channel, purpose: ctx.input.purpose,
      value: ctx.input.value, country: ctx.input.country, active: true,
    } },
  }),
})

export const retireContact = Norn.action(business, {
  id: "retire_contact",
  pins: { contact_point: ContactPoint },
  refusal: [Inactive],
  decide: ctx => ({
    refuse: [Norn.refuseIf(!ctx.contact_point.active, Inactive)],
    write: { contact_point: { active: false } },
  }),
})

export const Consent = Norn.object(business, {
  name: "Consent",
  implements: ["core.Process"],
  properties: {
    code: Code,
    party_code: Key,
    channel: Channel,
    purpose: T.enum(["marketing", "profiling", "sharing"]),
    evidence: T.text({ maxBytes: 240 }),
    given_at: T.instant(),
    withdrawn_at: T.option(T.instant()),
    withdrawn_code: Key,
  },
  links: { party: T.link(Party, "one") },
  unique: [["code"], ["party_code", "channel", "purpose", "withdrawn_code"]],
  lifecycle: { states: ["given", "withdrawn"], initial: "given", endings: { withdrawn: "cancelled" } },
})

export const giveConsent = Norn.action(business, {
  id: "give_consent",
  pins: { party: Party },
  produces: { consent: Consent },
  input: { code: Key, channel: Channel, purpose: Consent.properties.purpose, evidence: Consent.properties.evidence },
  refusal: [MissingValue, Inactive],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.evidence)) === 0, MissingValue),
      Norn.refuseIf(!ctx.party.active, Inactive),
    ],
    write: { consent: {
      party: ctx.party, code: ctx.input.code, party_code: ctx.party.code, channel: ctx.input.channel, purpose: ctx.input.purpose, evidence: ctx.input.evidence,
      given_at: ctx.now, withdrawn_at: null, withdrawn_code: "", status: "given",
    } },
  }),
})

export const AlreadyWithdrawn = Norn.refusal(business, { code: "already_withdrawn", status: "conflict", message: "This consent was already withdrawn." })
export const withdrawConsent = Norn.action(business, {
  id: "withdraw_consent",
  pins: { consent: Consent },
  refusal: [AlreadyWithdrawn],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.consent.status !== "given", AlreadyWithdrawn)],
    write: { consent: { status: "withdrawn", withdrawn_at: ctx.now, withdrawn_code: ctx.consent.code } },
  }),
})

export const closePlace = Norn.action(business, {
  id: "close_place",
  pins: { place: Place },
  refusal: [Inactive],
  decide: ctx => ({
    refuse: [Norn.refuseIf(!ctx.place.active, Inactive)],
    write: { place: { active: false } },
  }),
})
