import { Norn } from "@norn/authoring/v2"
import { blindCount, business, cost } from "./base.ts"
import { Adjustment, approveRule, postAdjustment, PostingRule, rejectAdjustment, retireRule } from "./books.ts"
import { acceptShift, TillShift } from "./cash.ts"
import { discardInvoice, Invoice, issueCreditNote, issueInvoice, issueOrderInvoice } from "./invoices.ts"
import { breachOrder, cancelLine, cancelOrder, completeOrder, Order, promiseOrder } from "./orders.ts"
import { approveReturn, cancelReturn, expireReturn, receiveReturn, Return, sendReturn } from "./returns.ts"
import { cancelShipment, confirmDelivery, failDelivery, Shipment, shipOut } from "./shipments.ts"
import { acceptCount, confirmCount, rejectCount, StockCount } from "./stock.ts"

const agreed = ["code", "kind", "due_at", "quantity", "unit", "currency", "currency_code", "total", "requested_by"]

const returned = ["code", "kind", "order_code", "line_code", "item_code", "due_at", "quantity", "unit", "currency", "currency_code", "amount", "requested_by"]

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
    { kind: "independentActor", action: shipOut, resource: Shipment, binding: "shipment", actorFields: ["packed_by"] },
    { kind: "independentActor", action: confirmDelivery, resource: Shipment, binding: "shipment", actorFields: ["packed_by"] },
    { kind: "independentActor", action: failDelivery, resource: Shipment, binding: "shipment", actorFields: ["packed_by"] },
    { kind: "emergencyStop", action: cancelShipment, resource: Shipment, binding: "shipment" },
    { kind: "independentActor", action: cancelLine, resource: Order, binding: "order", actorFields: ["requested_by"] },
    { kind: "independentActor", action: approveReturn, resource: Return, binding: "goods_return", actorFields: ["requested_by"] },
    { kind: "independentActor", action: cancelReturn, resource: Return, binding: "goods_return", actorFields: ["requested_by"] },
    { kind: "priorApproval", action: receiveReturn, resource: Return, binding: "goods_return", approvalActions: [approveReturn, cancelReturn], immutableTerms: returned },
    { kind: "priorApproval", action: sendReturn, resource: Return, binding: "goods_return", approvalActions: [approveReturn, cancelReturn], immutableTerms: returned },
    { kind: "priorApproval", action: expireReturn, resource: Return, binding: "goods_return", approvalActions: [approveReturn, cancelReturn], immutableTerms: returned },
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
