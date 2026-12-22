import { E, Norn, T } from "@norn/authoring/v2"

export const spaces = Norn.domain({
  namespace: "spaces",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "spaces.reader",
})

const Ref = T.text({ maxBytes: 64 })
const Name = T.text({ maxBytes: 120 })
const Pages = T.list(T.text({ maxBytes: 160 }), { maxLen: 8 })
const Pin = T.record({ id: Ref, name: Name, name_ar: Name, icon: Ref, tone: Ref, pages: Pages })
const Pins = T.list(Pin, { maxLen: 8 })
const Roles = T.list(Ref, { maxLen: 16 })

export const Space = Norn.object(spaces, {
  name: "Space",
  implements: ["core.Process"],
  properties: {
    code: Ref, name: Name, name_ar: Name, icon: Ref, fixed: T.bool(), place: T.int({ lo: 0, hi: 1000 }),
    roles: Roles, pins: Pins, arranged_by: T.text({ maxBytes: 256 }), arranged_at: T.instant(),
  },
  unique: [["code"]],
  invariants: {
    every_pin_once: row => E.distinctCount(row.pins, ["id"]) === E.len(row.pins),
    every_pin_opens_something: row => E.fold(row.pins, true, (ok, pin) => ok && E.len(pin.pages) > 0),
    a_fixed_space_has_pins: row => !row.fixed || E.len(row.pins) > 0,
  },
})

export const NotNamed = Norn.refusal(spaces, { code: "not_named", status: "invalid" })
export const SpaceFixed = Norn.refusal(spaces, { code: "space_fixed", status: "permission" })

export const openSpace = Norn.action(spaces, {
  id: "open_space",
  access: "spaces.operations",
  produces: { space: Space },
  input: { code: Ref, name: Name, name_ar: Name, icon: Ref, place: Space.properties.place, roles: Roles, pins: Pins },
  refusal: [NotNamed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.name)) === 0, NotNamed)],
    write: { space: {
      code: ctx.input.code, name: ctx.input.name, name_ar: ctx.input.name_ar, icon: ctx.input.icon, fixed: false, place: ctx.input.place,
      roles: ctx.input.roles, pins: ctx.input.pins, arranged_by: ctx.actor.id, arranged_at: ctx.now,
    } },
  }),
})

export const openFixedSpace = Norn.action(spaces, {
  id: "open_fixed_space",
  access: "spaces.operations",
  produces: { space: Space },
  input: { code: Ref, name: Name, name_ar: Name, icon: Ref, place: Space.properties.place, roles: Roles, pins: Pins },
  refusal: [NotNamed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.name)) === 0, NotNamed)],
    write: { space: {
      code: ctx.input.code, name: ctx.input.name, name_ar: ctx.input.name_ar, icon: ctx.input.icon, fixed: true, place: ctx.input.place,
      roles: ctx.input.roles, pins: ctx.input.pins, arranged_by: ctx.actor.id, arranged_at: ctx.now,
    } },
  }),
})

export const arrangeSpace = Norn.action(spaces, {
  id: "arrange_space",
  access: "spaces.operations",
  pins: { space: Space },
  input: { pins: Pins },
  refusal: [SpaceFixed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.space.fixed, SpaceFixed)],
    write: { space: { pins: ctx.input.pins, arranged_by: ctx.actor.id, arranged_at: ctx.now } },
  }),
})

export const inviteToSpace = Norn.action(spaces, {
  id: "invite_to_space",
  access: "spaces.operations",
  pins: { space: Space },
  input: { roles: Roles },
  refusal: [SpaceFixed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.space.fixed, SpaceFixed)],
    write: { space: { roles: ctx.input.roles, arranged_by: ctx.actor.id, arranged_at: ctx.now } },
  }),
})

export const reader = Norn.access(spaces, { id: "reader", roles: ["space_member", "space_manager", "space_setup"] })

export const operations = Norn.access(spaces, {
  id: "operations",
  grants: {
    space_manager: [openSpace, arrangeSpace, inviteToSpace],
    space_setup: [openFixedSpace],
  },
})

export const labels = Norn.lexicon(spaces, {
  id: "arabic",
  title: "Arabic labels",
  requiredLocales: ["ar"],
  reviewStatus: "needs_review",
  entries: [
    { target: { kind: "objectType", objectType: "spaces.Space" }, label: { ar: "مساحة" }, plural: { ar: { other: "المساحات" } } },
    { target: { kind: "property", objectType: "spaces.Space", property: "code" }, label: { ar: "الرمز" } },
    { target: { kind: "property", objectType: "spaces.Space", property: "name" }, label: { ar: "الاسم" } },
    { target: { kind: "property", objectType: "spaces.Space", property: "name_ar" }, label: { ar: "الاسم بالعربية" } },
    { target: { kind: "property", objectType: "spaces.Space", property: "icon" }, label: { ar: "الرمز المرئي" } },
    { target: { kind: "property", objectType: "spaces.Space", property: "fixed" }, label: { ar: "ثابتة" } },
    { target: { kind: "property", objectType: "spaces.Space", property: "place" }, label: { ar: "الترتيب" } },
    { target: { kind: "property", objectType: "spaces.Space", property: "roles" }, label: { ar: "الأدوار" } },
    { target: { kind: "property", objectType: "spaces.Space", property: "pins" }, label: { ar: "العناصر المثبتة" } },
    { target: { kind: "property", objectType: "spaces.Space", property: "arranged_by" }, label: { ar: "رتّبها" } },
    { target: { kind: "property", objectType: "spaces.Space", property: "arranged_at" }, label: { ar: "وقت الترتيب" } },
    { target: { kind: "action", actionId: "spaces.open_space" }, label: { ar: "إنشاء مساحة" } },
    { target: { kind: "action", actionId: "spaces.open_fixed_space" }, label: { ar: "إنشاء مساحة ثابتة" } },
    { target: { kind: "action", actionId: "spaces.arrange_space" }, label: { ar: "ترتيب المساحة" } },
    { target: { kind: "action", actionId: "spaces.invite_to_space" }, label: { ar: "دعوة أدوار إلى المساحة" } },
  ],
})
