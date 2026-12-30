import { Norn } from "@norn/authoring/v2"
import { blindCount, business, cost } from "./base.ts"
import { Adjustment, approveRule, postAdjustment, PostingRule, rejectAdjustment, retireRule } from "./books.ts"
import { acceptShift, TillShift } from "./cash.ts"
import { discardInvoice, Invoice, issueCreditNote, issueInvoice, issueOrderInvoice } from "./invoices.ts"
import { breachOrder, cancelOrder, completeOrder, Order, promiseOrder } from "./orders.ts"
import { acceptCount, confirmCount, rejectCount, StockCount } from "./stock.ts"

const agreed = ["code", "kind", "due_at", "quantity", "unit", "currency", "currency_code", "total", "requested_by"]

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
    { kind: "independentActor", action: promiseOrder, resource: Order, binding: "order", actorFields: ["requested_by"] },
    { kind: "independentActor", action: cancelOrder, resource: Order, binding: "order", actorFields: ["requested_by"] },
    { kind: "priorApproval", action: completeOrder, resource: Order, binding: "order", approvalActions: [promiseOrder, cancelOrder], immutableTerms: agreed },
    { kind: "priorApproval", action: breachOrder, resource: Order, binding: "order", approvalActions: [promiseOrder, cancelOrder], immutableTerms: agreed },
    { kind: "independentActor", action: issueInvoice, resource: Invoice, binding: "invoice", actorFields: ["prepared_by"] },
    { kind: "independentActor", action: issueOrderInvoice, resource: Invoice, binding: "invoice", actorFields: ["prepared_by"] },
    { kind: "independentActor", action: issueCreditNote, resource: Invoice, binding: "invoice", actorFields: ["prepared_by"] },
    { kind: "emergencyStop", action: discardInvoice, resource: Invoice, binding: "invoice" },
    { kind: "independentActor", action: approveRule, resource: PostingRule, binding: "rule", actorFields: ["proposed_by"] },
    { kind: "independentActor", action: retireRule, resource: PostingRule, binding: "rule", actorFields: ["proposed_by"] },
    { kind: "independentActor", action: postAdjustment, resource: Adjustment, binding: "adjustment", actorFields: ["prepared_by"] },
    { kind: "independentActor", action: rejectAdjustment, resource: Adjustment, binding: "adjustment", actorFields: ["prepared_by"] },
  ],
})
