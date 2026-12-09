import { E, Norn, T, marking } from "@norn/authoring/v2"

export const vault = Norn.domain({
  namespace: "vault",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "vault.desk",
})

export const Seal = Norn.object(vault, {
  name: "Seal",
  implements: ["finance.Session"],
  consumption: "affine",
  properties: { weight: T.int({ lo: 0, hi: 1000 }), note: T.option(T.int({ lo: 0, hi: 9 })) },
  lifecycle: { states: ["live", "spent"], initial: "live" },
})

export const Crate = Norn.object(vault, {
  name: "Crate",
  implements: ["inventory.Location"],
  properties: { weight: marking("vault.secret", T.int({ lo: 0, hi: 1000 })) },
})

export const Tag = Norn.object(vault, {
  name: "Tag",
  implements: ["inventory.Location"],
  properties: { weight: marking("vault.secret", T.int({ lo: 0, hi: 1000 })), heavy: T.bool() },
  links: { crate: T.link(Crate, "one") },
})

export const NoNote = Norn.refusal(vault, { code: "no_note" })

export const spend = Norn.action(vault, {
  id: "spend",
  consumes: { seal: Seal },
  refusal: [NoNote],
  decide: (_ctx) => ({
    refuse: [Norn.refuseIf(E.not(E.exists("seal", "note")), NoNote)],
    write: { seal: { status: "spent" } },
  }),
})

export const mint = Norn.action(vault, {
  id: "mint",
  produces: { seal: Seal },
  decide: (_ctx) => ({
    refuse: [],
    write: { seal: { weight: 1, status: "spent" } },
  }),
})

export const tag = Norn.action(vault, {
  id: "tag",
  pins: { crate: Crate },
  produces: { tag: Tag },
  decide: (ctx) => ({
    refuse: [],
    write: {
      tag: {
        weight: ctx.crate.weight,
        heavy: Norn.declassify(E.gt(ctx.crate.weight, E.int(500)), "vault.secret", "triage"),
      },
    },
  }),
})

export const desk = Norn.access(vault, {
  id: "desk",
  roles: ["clerk"],
  reveal: { auditor: ["vault.secret"] },
})
