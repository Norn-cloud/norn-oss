import { Norn, T } from "@norn/authoring/v2"

export const pay = Norn.domain({ namespace: "pay", version: "1.0.0", scope: ["org"], access: "pay.desk" })

export const desk = Norn.access(pay, { id: "desk", roles: ["clerk"] })

export const Order = Norn.object(pay, { name: "Order", implements: ["pay.Order"], properties: { note: T.text({ maxBytes: 32 }), payer: T.text({ maxBytes: 32 }), digest: T.text({ maxBytes: 128 }) } })

export const unknown = Norn.action(pay, { id: "unknown", pins: { order: Order }, acceptReceipt: { referenceField: "ref", manifestDigest: "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", digestProperty: "digest", resultBindings: { missing: "payer" } }, decide: (_ctx) => ({ refuse: [], write: { order: { note: "x" } } }) })

export const clobber = Norn.action(pay, { id: "clobber", pins: { order: Order }, acceptReceipt: { referenceField: "ref", manifestDigest: "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", digestProperty: "digest", resultBindings: { digest: "payer" } }, decide: (_ctx) => ({ refuse: [], write: { order: { note: "x" } } }) })

export const settled = Norn.action(pay, { id: "settled", pins: { order: Order }, acceptReceipt: { referenceField: "ref", manifestDigest: "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", digestProperty: "digest", resultBindings: { payer: "payer" } }, decide: (_ctx) => ({ refuse: [], write: { order: { note: "x" } } }) })
