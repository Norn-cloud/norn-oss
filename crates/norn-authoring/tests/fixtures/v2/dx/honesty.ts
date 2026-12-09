import { E, Norn, T } from "@norn/authoring/v2"

export const vault = Norn.domain({ namespace: "vault", version: "1.0.0", scope: ["org"], access: "vault.keeper" })

export const Box = Norn.object(vault, { name: "Box", implements: ["vault.Store"], properties: { held: T.int({ lo: 0, hi: 9 }) } })

export const open = Norn.action(vault, { id: "open", pins: { box: Box }, decide: (ctx) => ({ write: { box: { held: 0 } } }) })

export const ghostLaw = Norn.law({ id: "vault.ghost_positive", params: {}, slice: { row: { objectType: "vault.Ghost", key: "trigger" } }, holds: E.bool(true) })
