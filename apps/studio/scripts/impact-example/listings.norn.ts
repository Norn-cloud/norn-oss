import { Norn, T } from "@norn/authoring/v2"

export const listings = Norn.domain({
  namespace: "listings",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "listings.reader",
})

export const reader = Norn.access(listings, { id: "reader", roles: ["listing_reader", "listing_publisher"] })
export const Location = Norn.object(listings, {
  name: "Location",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 120 }),
    code: T.text({ maxBytes: 120 }),
    label: T.text({ maxBytes: 120 }),
    phone: T.text({ maxBytes: 64 }),
    regular_hours: T.text({ maxBytes: 120 }),
    special_hours: T.text({ maxBytes: 120 }),
    revision: T.int({ lo: 1, hi: 2000000000 }),
  },
  unique: [["code"]],
})

export const seed = Norn.action(listings, {
  id: "seed",
  access: "listings.permissions",
  produces: { location: Location },
  input: { code: T.text({ maxBytes: 120 }) },
  decide: ctx => ({
    write: { location: {
      id: ctx.input.code, code: ctx.input.code, label: "North store", phone: "555-0100",
      regular_hours: "09:00-17:00", special_hours: "09:00-17:00", revision: 1,
    } },
  }),
})

export const Stale = Norn.refusal(listings, { code: "stale", status: "conflict" })
export const patch = Norn.action(listings, {
  id: "patch",
  access: "listings.permissions",
  pins: { location: Location },
  input: { previous: T.int({ lo: 1, hi: 2000000000 }), hours: T.text({ maxBytes: 120 }) },
  refusal: [Stale],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.location.revision !== ctx.input.previous || ctx.location.revision >= 2000000000, Stale)],
    write: { location: { special_hours: ctx.input.hours, revision: ctx.location.revision + 1 } },
  }),
})

export const permissions = Norn.access(listings, { id: "permissions", grants: { listing_publisher: [seed, patch] } })
