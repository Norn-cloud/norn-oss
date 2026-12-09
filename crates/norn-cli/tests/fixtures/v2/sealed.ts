import { Norn, T, marking } from "@norn/authoring/v2"

export const sealed = Norn.domain({
  namespace: "sealed",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "sealed.desk",
})

export const Crate = Norn.object(sealed, {
  name: "Crate",
  implements: ["inventory.Location"],
  markings: ["sealed.secret"],
  properties: { weight: marking("sealed.secret", T.int({ lo: 0, hi: 1000 })) },
})

export const Tag = Norn.object(sealed, {
  name: "Tag",
  implements: ["inventory.Location"],
  properties: { weight: marking("sealed.secret", T.int({ lo: 0, hi: 1000 })) },
  links: { crate: T.link(Crate, "many") },
})

export const tag = Norn.action(sealed, {
  id: "tag",
  pins: { crate: Crate },
  produces: { tag: Tag },
  decide: (ctx) => ({ refuse: [], write: { tag: { weight: ctx.crate.weight } } }),
})

export const weigh = Norn.action(sealed, {
  id: "weigh",
  pins: { tag: Tag, crate: Crate },
  decide: (ctx) => ({ refuse: [], write: { tag: { weight: ctx.crate.weight } } }),
})

export const desk = Norn.access(sealed, {
  id: "desk",
  roles: ["clerk"],
  reveal: { auditor: ["sealed.secret"] },
})
