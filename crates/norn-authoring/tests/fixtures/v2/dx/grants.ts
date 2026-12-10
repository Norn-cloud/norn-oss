import { Norn, T } from "@norn/authoring/v2"

export const depot = Norn.domain({ namespace: "depot", version: "1.0.0", scope: ["org", "workspace"], access: "depot.floor" })

export const Bay = Norn.object(depot, { name: "Bay", implements: ["inventory.Location"], properties: { held: T.int({ lo: 0, hi: 100 }) } })

export const Till = Norn.object(depot, { name: "Till", implements: ["finance.CashContainer"], properties: { total: T.int({ lo: 0, hi: 100 }) } })

export const countBay = Norn.action(depot, { id: "count_bay", pins: { bay: Bay }, decide: (ctx) => ({ write: { bay: { held: 0 } } }) })

export const auditTill = Norn.action(depot, { id: "audit_till", pins: { till: Till }, decide: (ctx) => ({ write: { till: { total: 0 } } }) })

export const floor = Norn.access(depot, { id: "floor", roles: ["clerk"], grants: { picker: [countBay] }, reveal: { auditor: ["depot.count"] }, declassify: { scorer: ["depot.count"] } })
