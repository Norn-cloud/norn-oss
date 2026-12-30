import { Norn } from "@norn/authoring/v2"
import { blindCount, business, contact, cost, pay } from "./base.ts"
import { Adjustment, approveRule, postAdjustment, PostingRule, rejectAdjustment, retireRule } from "./books.ts"
import { acceptShift, Payment, recountTill, reversePayment, TillShift } from "./cash.ts"
import { adoptRecord, chargeFee, Debt, forgiveDebt, OutsideRecord, releaseFee, returnCard, setAsideRecord, StoredValue, takeBackCredit, undoSpend, voidDebt } from "./debts.ts"
import { disposeEquipment, Equipment } from "./equipment.ts"
import { discardInvoice, Invoice, issueCreditNote, issueInvoice, issueOrderCredit, issueOrderInvoice } from "./invoices.ts"
import { cancelProduction, confirmWorkCost, dropWorkCost, finishProduction, Production, scrapProduction, undoWorkCost, WorkCost } from "./making.ts"
import { breachOrder, cancelLine, cancelOrder, completeOrder, Order, promiseOrder, undoOrderMovement } from "./orders.ts"
import { approvePayout, cancelPayout, moneyBack, moneyBackAtTill, payBill, payBillAtTill, Payout, payOutAtTill, sendPayout, undoBillPayment, undoBillPaymentAtTill, undoRefund, undoRefundAtTill } from "./payouts.ts"
import { acceptTime, approveLeave, approvePay, approveRun, cancelLeave, cancelRun, closeEmptySlip, endPay, finishRun, Leave, PayRate, PayRun, payRun, paySlip, paySlipAtTill, refuseTime, rejectLeave, rejectPay, shortenPay, TimeEntry, undoRunPayment, undoSlipPayment, undoSlipPaymentAtTill, withdrawLeave, withdrawRun } from "./people.ts"
import { approveBudget, Budget, endBudget, rejectBudget } from "./planning.ts"
import { approveReturn, cancelReturn, expireReturn, giveBackSale, issueReturnCredit, receiveReturn, receiveReturnPart, Return, sendReturn } from "./returns.ts"
import { cancelShipment, confirmDelivery, failDelivery, Shipment, shipOut } from "./shipments.ts"
import { acceptCount, approveSlip, cancelSlip, confirmCount, convertStock, issueStock, Movement, receiveStock, rejectCount, reverseMovement, StockCount, StockSlip } from "./stock.ts"
import { Agreement, approvePrice, breachAgreement, cancelAgreement, completeAgreement, endPrice, Price, rejectPrice, signAgreement } from "./terms.ts"

const agreed = ["code", "kind", "due_at", "quantity", "unit", "currency", "currency_code", "total", "requested_by"]

const returned = ["code", "kind", "order_code", "line_code", "item_code", "due_at", "quantity", "unit", "currency", "currency_code", "amount", "requested_by"]

const signed = ["code", "title", "kind", "starts_on", "ends_on", "due_at", "quantity", "unit", "currency", "currency_code", "payment_days", "credit_limit", "discount_bps", "commission_bps", "notice_days", "bill_every", "bill_amount", "first_bill_on", "requested_by"]

const sent = ["code", "account_code", "reason", "pays_code", "due_at", "quantity", "unit", "currency", "currency_code", "requested_by"]
const slipped = ["code", "stock_code", "reason", "incoming", "quantity", "cost_currency", "happened_at", "product_code", "made", "content", "requested_by"]
const paid = ["code", "employer_code", "period_code", "kind", "slips", "paid_through", "currency_code", "prepared_by"]

export const operations = Norn.access(business, {
  id: "operations",
  roles: ["owner"],
  reveal: { owner: [cost, blindCount, contact, pay] },
  declassify: { owner: [cost, blindCount, contact, pay] },
  separationOfDuties: [
    { kind: "independentActor", action: acceptCount, resource: StockCount, binding: "count", actorFields: ["counted_by"] },
    { kind: "independentActor", action: confirmCount, resource: StockCount, binding: "count", actorFields: ["counted_by"] },
    { kind: "independentActor", action: rejectCount, resource: StockCount, binding: "count", actorFields: ["counted_by"] },
    { kind: "independentActor", action: acceptShift, resource: TillShift, binding: "shift", actorFields: ["cashier"] },
    { kind: "independentActor", action: recountTill, resource: TillShift, binding: "shift", actorFields: ["cashier"] },
    { kind: "independentActor", action: reversePayment, resource: Payment, binding: "original", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: reverseMovement, resource: Movement, binding: "original", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: undoOrderMovement, resource: Movement, binding: "original", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: promiseOrder, resource: Order, binding: "order", actorFields: ["requested_by"] },
    { kind: "independentActor", action: cancelOrder, resource: Order, binding: "order", actorFields: ["requested_by"] },
    { kind: "independentActor", action: signAgreement, resource: Agreement, binding: "agreement", actorFields: ["requested_by"] },
    { kind: "independentActor", action: cancelAgreement, resource: Agreement, binding: "agreement", actorFields: ["requested_by"] },
    { kind: "priorApproval", action: completeAgreement, resource: Agreement, binding: "agreement", approvalActions: [signAgreement, cancelAgreement], immutableTerms: signed },
    { kind: "priorApproval", action: breachAgreement, resource: Agreement, binding: "agreement", approvalActions: [signAgreement, cancelAgreement], immutableTerms: signed },
    { kind: "independentActor", action: forgiveDebt, resource: Debt, binding: "debt", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: approvePay, resource: PayRate, binding: "rate", actorFields: ["proposed_by"] },
    { kind: "independentActor", action: rejectPay, resource: PayRate, binding: "rate", actorFields: ["proposed_by"] },
    { kind: "independentActor", action: endPay, resource: PayRate, binding: "rate", actorFields: ["proposed_by"] },
    { kind: "independentActor", action: approveLeave, resource: Leave, binding: "leave", actorFields: ["requested_by"] },
    { kind: "independentActor", action: rejectLeave, resource: Leave, binding: "leave", actorFields: ["requested_by"] },
    { kind: "independentActor", action: cancelLeave, resource: Leave, binding: "leave", actorFields: ["requested_by"] },
    { kind: "independentActor", action: approveRun, resource: PayRun, binding: "run", actorFields: ["prepared_by"] },
    { kind: "independentActor", action: withdrawRun, resource: PayRun, binding: "run", actorFields: ["prepared_by"] },
    { kind: "independentActor", action: disposeEquipment, resource: Equipment, binding: "equipment", actorFields: ["registered_by"] },
    { kind: "priorApproval", action: payRun, resource: PayRun, binding: "run", approvalActions: [approveRun, withdrawRun], immutableTerms: paid },
    { kind: "priorApproval", action: paySlip, resource: PayRun, binding: "run", approvalActions: [approveRun, withdrawRun], immutableTerms: paid },
    { kind: "priorApproval", action: closeEmptySlip, resource: PayRun, binding: "run", approvalActions: [approveRun, withdrawRun], immutableTerms: paid },
    { kind: "priorApproval", action: finishRun, resource: PayRun, binding: "run", approvalActions: [approveRun, withdrawRun], immutableTerms: paid },
    { kind: "emergencyStop", action: withdrawLeave, resource: Leave, binding: "leave" },
    { kind: "emergencyStop", action: cancelRun, resource: PayRun, binding: "run" },
    { kind: "independentActor", action: approvePayout, resource: Payout, binding: "payout", actorFields: ["requested_by"] },
    { kind: "independentActor", action: cancelPayout, resource: Payout, binding: "payout", actorFields: ["requested_by"] },
    { kind: "priorApproval", action: sendPayout, resource: Payout, binding: "payout", approvalActions: [approvePayout, cancelPayout], immutableTerms: sent },
    { kind: "priorApproval", action: payOutAtTill, resource: Payout, binding: "payout", approvalActions: [approvePayout, cancelPayout], immutableTerms: sent },
    { kind: "priorApproval", action: payBill, resource: Payout, binding: "payout", approvalActions: [approvePayout, cancelPayout], immutableTerms: sent },
    { kind: "priorApproval", action: moneyBack, resource: Payout, binding: "payout", approvalActions: [approvePayout, cancelPayout], immutableTerms: sent },
    { kind: "priorApproval", action: payBillAtTill, resource: Payout, binding: "payout", approvalActions: [approvePayout, cancelPayout], immutableTerms: sent },
    { kind: "priorApproval", action: moneyBackAtTill, resource: Payout, binding: "payout", approvalActions: [approvePayout, cancelPayout], immutableTerms: sent },
    { kind: "independentActor", action: approveSlip, resource: StockSlip, binding: "slip", actorFields: ["requested_by"] },
    { kind: "independentActor", action: cancelSlip, resource: StockSlip, binding: "slip", actorFields: ["requested_by"] },
    { kind: "priorApproval", action: receiveStock, resource: StockSlip, binding: "slip", approvalActions: [approveSlip, cancelSlip], immutableTerms: slipped },
    { kind: "priorApproval", action: issueStock, resource: StockSlip, binding: "slip", approvalActions: [approveSlip, cancelSlip], immutableTerms: slipped },
    { kind: "priorApproval", action: convertStock, resource: StockSlip, binding: "slip", approvalActions: [approveSlip, cancelSlip], immutableTerms: slipped },
    { kind: "independentActor", action: approveBudget, resource: Budget, binding: "budget", actorFields: ["proposed_by"] },
    { kind: "independentActor", action: endBudget, resource: Budget, binding: "budget", actorFields: ["proposed_by"] },
    { kind: "independentActor", action: rejectBudget, resource: Budget, binding: "budget", actorFields: ["proposed_by"] },
    { kind: "independentActor", action: finishProduction, resource: Production, binding: "production", actorFields: ["opened_by"] },
    { kind: "independentActor", action: scrapProduction, resource: Production, binding: "production", actorFields: ["opened_by"] },
    { kind: "independentActor", action: confirmWorkCost, resource: WorkCost, binding: "work", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: dropWorkCost, resource: WorkCost, binding: "work", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: undoWorkCost, resource: WorkCost, binding: "work", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: voidDebt, resource: Debt, binding: "debt", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: chargeFee, resource: OutsideRecord, binding: "record", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: setAsideRecord, resource: OutsideRecord, binding: "record", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: acceptTime, resource: TimeEntry, binding: "entry", actorFields: ["entered_by"] },
    { kind: "independentActor", action: refuseTime, resource: TimeEntry, binding: "entry", actorFields: ["entered_by"] },
    { kind: "emergencyStop", action: cancelProduction, resource: Production, binding: "production" },
    { kind: "independentActor", action: approvePrice, resource: Price, binding: "price", actorFields: ["proposed_by"] },
    { kind: "independentActor", action: rejectPrice, resource: Price, binding: "price", actorFields: ["proposed_by"] },
    { kind: "independentActor", action: endPrice, resource: Price, binding: "price", actorFields: ["proposed_by"] },
    { kind: "independentActor", action: shipOut, resource: Shipment, binding: "shipment", actorFields: ["packed_by"] },
    { kind: "independentActor", action: confirmDelivery, resource: Shipment, binding: "shipment", actorFields: ["packed_by"] },
    { kind: "independentActor", action: failDelivery, resource: Shipment, binding: "shipment", actorFields: ["packed_by"] },
    { kind: "emergencyStop", action: cancelShipment, resource: Shipment, binding: "shipment" },
    { kind: "independentActor", action: cancelLine, resource: Order, binding: "order", actorFields: ["requested_by"] },
    { kind: "independentActor", action: approveReturn, resource: Return, binding: "goods_return", actorFields: ["requested_by"] },
    { kind: "independentActor", action: cancelReturn, resource: Return, binding: "goods_return", actorFields: ["requested_by"] },
    { kind: "priorApproval", action: receiveReturn, resource: Return, binding: "goods_return", approvalActions: [approveReturn, cancelReturn], immutableTerms: returned },
    { kind: "priorApproval", action: receiveReturnPart, resource: Return, binding: "goods_return", approvalActions: [approveReturn, cancelReturn], immutableTerms: returned },
    { kind: "priorApproval", action: sendReturn, resource: Return, binding: "goods_return", approvalActions: [approveReturn, cancelReturn], immutableTerms: returned },
    { kind: "priorApproval", action: giveBackSale, resource: Return, binding: "goods_return", approvalActions: [approveReturn, cancelReturn], immutableTerms: returned },
    { kind: "priorApproval", action: expireReturn, resource: Return, binding: "goods_return", approvalActions: [approveReturn, cancelReturn], immutableTerms: returned },
    { kind: "priorApproval", action: completeOrder, resource: Order, binding: "order", approvalActions: [promiseOrder, cancelOrder], immutableTerms: agreed },
    { kind: "priorApproval", action: breachOrder, resource: Order, binding: "order", approvalActions: [promiseOrder, cancelOrder], immutableTerms: agreed },
    { kind: "independentActor", action: issueInvoice, resource: Invoice, binding: "invoice", actorFields: ["prepared_by"] },
    { kind: "independentActor", action: issueOrderInvoice, resource: Invoice, binding: "invoice", actorFields: ["prepared_by"] },
    { kind: "independentActor", action: issueCreditNote, resource: Invoice, binding: "invoice", actorFields: ["prepared_by"] },
    { kind: "independentActor", action: issueOrderCredit, resource: Invoice, binding: "invoice", actorFields: ["prepared_by"] },
    { kind: "independentActor", action: issueReturnCredit, resource: Invoice, binding: "invoice", actorFields: ["prepared_by"] },
    { kind: "emergencyStop", action: discardInvoice, resource: Invoice, binding: "invoice" },
    { kind: "independentActor", action: adoptRecord, resource: OutsideRecord, binding: "record", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: approveRule, resource: PostingRule, binding: "rule", actorFields: ["proposed_by"] },
    { kind: "independentActor", action: retireRule, resource: PostingRule, binding: "rule", actorFields: ["proposed_by"] },
    { kind: "independentActor", action: postAdjustment, resource: Adjustment, binding: "adjustment", actorFields: ["prepared_by"] },
    { kind: "independentActor", action: rejectAdjustment, resource: Adjustment, binding: "adjustment", actorFields: ["prepared_by"] },
    { kind: "independentActor", action: undoBillPayment, resource: Payment, binding: "payment", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: undoBillPaymentAtTill, resource: Payment, binding: "payment", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: undoRefund, resource: Payment, binding: "refund", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: undoRefundAtTill, resource: Payment, binding: "refund", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: undoSpend, resource: Payment, binding: "original", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: takeBackCredit, resource: Payment, binding: "payment", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: releaseFee, resource: Payment, binding: "payment", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: undoSlipPayment, resource: Payment, binding: "payment", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: undoSlipPaymentAtTill, resource: Payment, binding: "payment", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: undoRunPayment, resource: Payment, binding: "payment", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: returnCard, resource: StoredValue, binding: "card", actorFields: ["issued_by"] },
    { kind: "independentActor", action: shortenPay, resource: PayRate, binding: "rate", actorFields: ["proposed_by"] },
    { kind: "priorApproval", action: payRun, resource: Payout, binding: "payout", approvalActions: [approvePayout, cancelPayout], immutableTerms: sent },
    { kind: "priorApproval", action: paySlip, resource: Payout, binding: "payout", approvalActions: [approvePayout, cancelPayout], immutableTerms: sent },
    { kind: "priorApproval", action: paySlipAtTill, resource: Payout, binding: "payout", approvalActions: [approvePayout, cancelPayout], immutableTerms: sent },
    { kind: "priorApproval", action: paySlipAtTill, resource: PayRun, binding: "run", approvalActions: [approveRun, withdrawRun], immutableTerms: paid },
  ],
})
