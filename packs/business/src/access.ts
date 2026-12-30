import { Norn } from "@norn/authoring/v2"
import { blindCount, business, cost } from "./base.ts"
import { acceptShift, TillShift } from "./cash.ts"
import { acceptCount, confirmCount, rejectCount, StockCount } from "./stock.ts"

export const operations = Norn.access(business, {
  id: "operations",
  roles: ["owner"],
  reveal: { owner: [cost, blindCount] },
  declassify: { owner: [cost, blindCount] },
  separationOfDuties: [
    { kind: "independentActor", action: acceptCount, resource: StockCount, binding: "count", actorFields: ["counted_by"] },
    { kind: "independentActor", action: confirmCount, resource: StockCount, binding: "count", actorFields: ["counted_by"] },
    { kind: "independentActor", action: rejectCount, resource: StockCount, binding: "count", actorFields: ["counted_by"] },
    { kind: "independentActor", action: acceptShift, resource: TillShift, binding: "shift", actorFields: ["cashier"] },
  ],
})
