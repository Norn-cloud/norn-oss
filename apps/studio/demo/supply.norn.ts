import { E, Norn, T } from "@norn/authoring/v2"

const Text = T.text({ maxBytes: 120 })
const Units = T.int({ lo: 0, hi: 100000 })
const currencySource = { property: "currency" }
const EnteredAmount = T.decimal({ scale: 2, lo: "0.00", hi: "1000000.00" })
const UnitAmount = T.decimal({ scale: 2, lo: "0.00", hi: "1000000.00", currencySource })
const Total = T.decimal({ scale: 2, lo: "0.00", hi: "100000000000.00", currencySource, additivity: { kind: "additive" } })
const Margin = T.decimal({ scale: 2, lo: "-1000000.00", hi: "1000000.00", currencySource })
const Revision = T.int({ lo: 1, hi: 2000000000 })
const Person = T.text({ maxBytes: 256 })
const Stage = T.enum(["draft", "pending", "approved", "declined", "received"])
const Step = T.enum(["create", "bring_in", "edit", "submit", "withdraw", "approve", "decline"])
const Word = T.text({ maxBytes: 24 })

export const supply = Norn.domain({
  namespace: "supply",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "supply.reader",
})

export const reader = Norn.access(supply, { id: "reader", roles: ["supply_buyer", "supply_approver"] })
export const NoSupplierNumber = Norn.refusal(supply, { code: "supplier_number_missing", status: "precondition" })
export const NoSupplierName = Norn.refusal(supply, { code: "supplier_name_missing", status: "precondition" })
export const NoNumber = Norn.refusal(supply, { code: "order_number_missing", status: "precondition" })
export const NoProduct = Norn.refusal(supply, { code: "product_missing", status: "precondition" })
export const NoCost = Norn.refusal(supply, { code: "cost_per_unit_missing", status: "precondition" })
export const NoUnits = Norn.refusal(supply, { code: "no_units", status: "precondition" })
export const OverLimit = Norn.refusal(supply, { code: "over_limit", status: "precondition" })
export const PromisedEarly = Norn.refusal(supply, { code: "promised_before_ordered", status: "precondition" })
export const StaleRevision = Norn.refusal(supply, { code: "stale_revision", status: "conflict" })
export const WrongStage = Norn.refusal(supply, { code: "wrong_stage", status: "precondition" })
export const IndependentStep = Norn.refusal(supply, { code: "independent_step", status: "permission" })

export const OtherSupplier = Norn.refusal(supply, { code: "other_supplier", status: "precondition" })
export const OtherCurrency = Norn.refusal(supply, { code: "not_in_company_currency", status: "precondition" })

export const Supplier = Norn.object(supply, {
  name: "Supplier",
  implements: ["core.Agent"],
  properties: { id: Text, reference: Text, display_name: T.named("core.display_name", T.text({ maxBytes: 96 })), kind: T.enum(["organization"]), currency: T.currency(), on_order: Total },
  unique: [["reference"]],
})

export const PurchaseOrder = Norn.object(supply, {
  name: "PurchaseOrder",
  implements: ["core.Process"],
  properties: {
    id: Text, code: Text, label: Text, reference: Text,
    supplier: Text, supplier_record_ref: Text,
    product: Text,
    units: Units,
    unit_cost: UnitAmount,
    unit_price: UnitAmount,
    ordered_on: T.date(),
    promised_on: T.date(),
    received_on: T.option(T.date()),
    approval_asked_on: T.option(T.date()),
    approval_given_on: T.option(T.date()),
    currency: T.currency(),
    order_total: Total,
    unit_margin: Margin,
    stage: Stage, revision: Revision,
    created_by: Person, updated_by: Person, updated_at: T.instant(),
  },
  links: { supplier_record: T.link(Supplier, "one") },
  unique: [["reference"]],
})

export const StepEvent = Norn.object(supply, {
  name: "StepEvent",
  implements: ["core.Process"],
  properties: {
    record_ref: Text, revision: Revision, step_key: Step, step_label: Text,
    from_stage: Word, to_stage: Word, actor_id: Person, occurred_at: T.instant(),
    currency: T.currency(),
    product: T.option(Text), units: T.option(Units), unit_cost: T.option(UnitAmount), unit_price: T.option(UnitAmount),
    order_total: T.option(Total), unit_margin: T.option(Margin), ordered_on: T.option(T.date()), promised_on: T.option(T.date()),
  },
  links: { record: T.link(PurchaseOrder, "one") },
  unique: [["record_ref", "revision"]],
})

export const add_supplier = Norn.action(supply, {
  id: "add_supplier",
  access: "supply.permissions",
  produces: { supplier: Supplier },
  input: { reference: Text, display_name: Text, currency: T.currency() },
  refusal: [NoSupplierNumber, NoSupplierName, OtherCurrency],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.trim(ctx.input.reference) === "", NoSupplierNumber), Norn.refuseIf(E.trim(ctx.input.display_name) === "", NoSupplierName), Norn.refuseIf(ctx.input.currency !== "USD", OtherCurrency)],
    write: { supplier: { id: ctx.input.reference, reference: ctx.input.reference, display_name: ctx.input.display_name, kind: "organization", currency: ctx.input.currency, on_order: E.dec("0.00") } },
  }),
})

export const new_order = Norn.action(supply, {
  id: "new_order",
  access: "supply.permissions",
  pins: { supplier: Supplier },
  produces: { record: PurchaseOrder, event: StepEvent },
  input: { reference: Text, currency: T.currency(), product: Text, units: Units, unit_cost: EnteredAmount, unit_price: EnteredAmount, ordered_on: T.date(), promised_on: T.date(), },
  refusal: [NoNumber, NoProduct, NoUnits, NoCost, PromisedEarly, OtherCurrency, OverLimit, OtherSupplier],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.trim(ctx.input.reference) === "", NoNumber), Norn.refuseIf(E.trim(ctx.input.product) === "", NoProduct), Norn.refuseIf(ctx.input.units <= 0, NoUnits), Norn.refuseIf(E.le(ctx.input.unit_cost, E.dec("0.00")), NoCost), Norn.refuseIf(E.lt(ctx.input.promised_on, ctx.input.ordered_on), PromisedEarly), Norn.refuseIf(ctx.input.currency !== "USD", OtherCurrency), Norn.refuseIf(E.gt(E.mul(ctx.input.unit_cost, ctx.input.units), E.dec("40000.00")), OverLimit), Norn.refuseIf(ctx.supplier.currency !== ctx.input.currency, OtherSupplier)],
    write: { record: {
      id: ctx.input.reference, code: ctx.input.reference, label: ctx.input.product, reference: ctx.input.reference, currency: ctx.input.currency,
      supplier: ctx.supplier.display_name, supplier_record: ctx.supplier, supplier_record_ref: ctx.supplier.id,
      product: ctx.input.product,
      units: ctx.input.units,
      unit_cost: ctx.input.unit_cost,
      unit_price: ctx.input.unit_price,
      ordered_on: ctx.input.ordered_on,
      promised_on: ctx.input.promised_on,
      order_total: E.mul(ctx.input.unit_cost, ctx.input.units), unit_margin: E.sub(ctx.input.unit_price, ctx.input.unit_cost),
      stage: "draft", revision: 1, created_by: ctx.actor.id, updated_by: ctx.actor.id, updated_at: ctx.now,
    }, event: {
      record: ctx.input.reference, record_ref: ctx.input.reference, revision: 1, step_key: "create", step_label: "Created",
      from_stage: "", to_stage: "draft", actor_id: ctx.actor.id, occurred_at: ctx.now, currency: ctx.input.currency,
      product: ctx.input.product, units: ctx.input.units, unit_cost: ctx.input.unit_cost, unit_price: ctx.input.unit_price,
      order_total: E.mul(ctx.input.unit_cost, ctx.input.units), unit_margin: E.sub(ctx.input.unit_price, ctx.input.unit_cost),
      ordered_on: ctx.input.ordered_on, promised_on: ctx.input.promised_on,
    } },
  }),
})

export const bring_in = Norn.action(supply, {
  id: "bring_in",
  access: "supply.permissions",
  pins: { supplier: Supplier },
  produces: { record: PurchaseOrder, event: StepEvent },
  input: { reference: Text, currency: T.currency(), product: Text, units: Units, unit_cost: EnteredAmount, unit_price: EnteredAmount, ordered_on: T.date(), promised_on: T.date(), received_on: T.option(T.date()), approval_asked_on: T.option(T.date()), approval_given_on: T.option(T.date()), },
  refusal: [NoNumber, NoProduct, NoUnits, NoCost, PromisedEarly, OtherCurrency, OverLimit, OtherSupplier],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.trim(ctx.input.reference) === "", NoNumber), Norn.refuseIf(E.trim(ctx.input.product) === "", NoProduct), Norn.refuseIf(ctx.input.units <= 0, NoUnits), Norn.refuseIf(E.le(ctx.input.unit_cost, E.dec("0.00")), NoCost), Norn.refuseIf(E.lt(ctx.input.promised_on, ctx.input.ordered_on), PromisedEarly), Norn.refuseIf(ctx.input.currency !== "USD", OtherCurrency), Norn.refuseIf(E.gt(E.mul(ctx.input.unit_cost, ctx.input.units), E.dec("40000.00")), OverLimit), Norn.refuseIf(ctx.supplier.currency !== ctx.input.currency, OtherSupplier)],
    write: { record: {
      id: ctx.input.reference, code: ctx.input.reference, label: ctx.input.product, reference: ctx.input.reference, currency: ctx.input.currency,
      supplier: ctx.supplier.display_name, supplier_record: ctx.supplier, supplier_record_ref: ctx.supplier.id,
      product: ctx.input.product,
      units: ctx.input.units,
      unit_cost: ctx.input.unit_cost,
      unit_price: ctx.input.unit_price,
      ordered_on: ctx.input.ordered_on,
      promised_on: ctx.input.promised_on,
      received_on: ctx.input.received_on,
      approval_asked_on: ctx.input.approval_asked_on,
      approval_given_on: ctx.input.approval_given_on,
      order_total: E.mul(ctx.input.unit_cost, ctx.input.units), unit_margin: E.sub(ctx.input.unit_price, ctx.input.unit_cost),
      stage: "received", revision: 1, created_by: ctx.actor.id, updated_by: ctx.actor.id, updated_at: ctx.now,
    }, event: {
      record: ctx.input.reference, record_ref: ctx.input.reference, revision: 1, step_key: "bring_in", step_label: "Brought in",
      from_stage: "", to_stage: "received", actor_id: ctx.actor.id, occurred_at: ctx.now, currency: ctx.input.currency,
      product: ctx.input.product, units: ctx.input.units, unit_cost: ctx.input.unit_cost, unit_price: ctx.input.unit_price,
      order_total: E.mul(ctx.input.unit_cost, ctx.input.units), unit_margin: E.sub(ctx.input.unit_price, ctx.input.unit_cost),
      ordered_on: ctx.input.ordered_on, promised_on: ctx.input.promised_on,
    } },
  }),
})

export const edit = Norn.action(supply, {
  id: "edit",
  access: "supply.permissions",
  pins: { record: PurchaseOrder },
  produces: { event: StepEvent },
  input: { previous: Revision, product: Text, units: Units, unit_cost: EnteredAmount, unit_price: EnteredAmount, ordered_on: T.date(), promised_on: T.date() },
  refusal: [StaleRevision, WrongStage, NoProduct, NoUnits, NoCost, PromisedEarly, OtherCurrency, OverLimit],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.record.revision !== ctx.input.previous, StaleRevision), Norn.refuseIf(ctx.record.stage !== "draft", WrongStage), Norn.refuseIf(E.trim(ctx.input.product) === "", NoProduct), Norn.refuseIf(ctx.input.units <= 0, NoUnits), Norn.refuseIf(E.le(ctx.input.unit_cost, E.dec("0.00")), NoCost), Norn.refuseIf(E.lt(ctx.input.promised_on, ctx.input.ordered_on), PromisedEarly), Norn.refuseIf(ctx.record.currency !== "USD", OtherCurrency), Norn.refuseIf(E.gt(E.mul(ctx.input.unit_cost, ctx.input.units), E.dec("40000.00")), OverLimit)],
    write: { record: {
      product: ctx.input.product,
      units: ctx.input.units,
      unit_cost: ctx.input.unit_cost,
      unit_price: ctx.input.unit_price,
      ordered_on: ctx.input.ordered_on,
      promised_on: ctx.input.promised_on,
      order_total: E.mul(ctx.input.unit_cost, ctx.input.units), unit_margin: E.sub(ctx.input.unit_price, ctx.input.unit_cost),
      label: ctx.input.product,
      revision: ctx.record.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now,
    }, event: {
      record: ctx.record, record_ref: ctx.record.reference, revision: ctx.record.revision + 1, step_key: "edit", step_label: "Edited",
      from_stage: "draft", to_stage: "draft", actor_id: ctx.actor.id, occurred_at: ctx.now, currency: ctx.record.currency,
      product: ctx.input.product, units: ctx.input.units, unit_cost: ctx.input.unit_cost, unit_price: ctx.input.unit_price,
      order_total: E.mul(ctx.input.unit_cost, ctx.input.units), unit_margin: E.sub(ctx.input.unit_price, ctx.input.unit_cost),
      ordered_on: ctx.input.ordered_on, promised_on: ctx.input.promised_on,
    } },
  }),
})

export const submit = Norn.action(supply, {
  id: "submit",
  access: "supply.permissions",
  pins: { record: PurchaseOrder },
  produces: { event: StepEvent },
  input: { previous: Revision },
  refusal: [StaleRevision, WrongStage],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.record.revision !== ctx.input.previous, StaleRevision), Norn.refuseIf(ctx.record.stage !== "draft", WrongStage)],
    write: { record: {
      stage: "pending", approval_asked_on: ctx.today,
      revision: ctx.record.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now,
    }, event: {
      record: ctx.record, record_ref: ctx.record.reference, revision: ctx.record.revision + 1, step_key: "submit", step_label: "Send for approval",
      from_stage: "draft", to_stage: "pending", actor_id: ctx.actor.id, occurred_at: ctx.now, currency: ctx.record.currency,
    } },
  }),
})

export const withdraw = Norn.action(supply, {
  id: "withdraw",
  access: "supply.permissions",
  pins: { record: PurchaseOrder },
  produces: { event: StepEvent },
  input: { previous: Revision },
  refusal: [StaleRevision, WrongStage],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.record.revision !== ctx.input.previous, StaleRevision), Norn.refuseIf(ctx.record.stage !== "pending", WrongStage)],
    write: { record: {
      stage: "draft", approval_asked_on: null,
      revision: ctx.record.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now,
    }, event: {
      record: ctx.record, record_ref: ctx.record.reference, revision: ctx.record.revision + 1, step_key: "withdraw", step_label: "Withdraw",
      from_stage: "pending", to_stage: "draft", actor_id: ctx.actor.id, occurred_at: ctx.now, currency: ctx.record.currency,
    } },
  }),
})

export const approve = Norn.action(supply, {
  id: "approve",
  access: "supply.permissions",
  pins: { record: PurchaseOrder, supplier: Supplier },
  produces: { event: StepEvent },
  input: { previous: Revision },
  refusal: [StaleRevision, WrongStage, OtherSupplier, IndependentStep],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.record.revision !== ctx.input.previous, StaleRevision), Norn.refuseIf(ctx.record.stage !== "pending", WrongStage), Norn.refuseIf(ctx.record.supplier_record_ref !== ctx.supplier.id, OtherSupplier), Norn.refuseIf(ctx.supplier.currency !== ctx.record.currency, OtherSupplier), Norn.refuseIf(E.or(ctx.actor.id === ctx.record.created_by, ctx.actor.id === ctx.record.updated_by), IndependentStep)],
    write: { record: {
      stage: "approved", approval_given_on: ctx.today,
      revision: ctx.record.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now,
    }, supplier: { on_order: E.add(ctx.supplier.on_order, ctx.record.order_total) }, event: {
      record: ctx.record, record_ref: ctx.record.reference, revision: ctx.record.revision + 1, step_key: "approve", step_label: "Approve",
      from_stage: "pending", to_stage: "approved", actor_id: ctx.actor.id, occurred_at: ctx.now, currency: ctx.record.currency,
    } },
  }),
})

export const decline = Norn.action(supply, {
  id: "decline",
  access: "supply.permissions",
  pins: { record: PurchaseOrder },
  produces: { event: StepEvent },
  input: { previous: Revision },
  refusal: [StaleRevision, WrongStage, IndependentStep],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.record.revision !== ctx.input.previous, StaleRevision), Norn.refuseIf(ctx.record.stage !== "pending", WrongStage), Norn.refuseIf(E.or(ctx.actor.id === ctx.record.created_by, ctx.actor.id === ctx.record.updated_by), IndependentStep)],
    write: { record: {
      stage: "declined",
      revision: ctx.record.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now,
    }, event: {
      record: ctx.record, record_ref: ctx.record.reference, revision: ctx.record.revision + 1, step_key: "decline", step_label: "Decline",
      from_stage: "pending", to_stage: "declined", actor_id: ctx.actor.id, occurred_at: ctx.now, currency: ctx.record.currency,
    } },
  }),
})

export const permissions = Norn.access(supply, {
  id: "permissions",
  grants: {
    supply_buyer: [add_supplier, new_order, bring_in, edit, submit, withdraw, approve],
    supply_approver: [approve, decline],
  },
})

export const labels = Norn.lexicon(supply, {
  id: "labels",
  requiredLocales: ["en", "ar"],
  reviewStatus: "needs_review",
  entries: [
    { target: { kind: "objectType", objectType: "supply.PurchaseOrder" }, label: { en: "Purchase order", ar: "طلب شراء" }, plural: { en: { other: "Purchase orders" }, ar: { other: "طلبات الشراء" } } },
    { target: { kind: "objectType", objectType: "supply.Supplier" }, label: { en: "Supplier", ar: "مورّد" }, plural: { en: { other: "Suppliers" }, ar: { other: "المورّدون" } } },
    { target: { kind: "property", objectType: "supply.Supplier", property: "reference" }, label: { en: "Supplier number", ar: "رقم المورّد" } },
    { target: { kind: "property", objectType: "supply.Supplier", property: "display_name" }, label: { en: "Name", ar: "الاسم" } },
    { target: { kind: "property", objectType: "supply.Supplier", property: "kind" }, label: { en: "Kind", ar: "النوع" } },
    { target: { kind: "property", objectType: "supply.Supplier", property: "currency" }, label: { en: "Currency", ar: "العملة" } },
    { target: { kind: "property", objectType: "supply.Supplier", property: "on_order" }, label: { en: "Approved and on order", ar: "معتمد وقيد الطلب" } },
    { target: { kind: "action", actionId: "supply.add_supplier" }, label: { en: "Add a supplier", ar: "إضافة مورّد" } },
    { target: { kind: "objectType", objectType: "supply.StepEvent" }, label: { en: "Order step", ar: "خطوة طلب" }, plural: { en: { other: "Order steps" }, ar: { other: "خطوات الطلبات" } } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "supplier" }, label: { en: "Supplier name", ar: "اسم المورّد" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "supplier_record_ref" }, label: { en: "Supplier", ar: "المورّد" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "product" }, label: { en: "Product", ar: "المنتج" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "units" }, label: { en: "Units", ar: "الوحدات" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "unit_cost" }, label: { en: "Cost per unit", ar: "تكلفة الوحدة" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "unit_price" }, label: { en: "Sale price per unit", ar: "سعر بيع الوحدة" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "order_total" }, label: { en: "Order cost", ar: "تكلفة الطلب" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "unit_margin" }, label: { en: "Margin per unit", ar: "هامش الوحدة" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "ordered_on" }, label: { en: "Ordered", ar: "تاريخ الطلب" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "promised_on" }, label: { en: "Promised", ar: "موعد التسليم" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "received_on" }, label: { en: "Received", ar: "تاريخ الاستلام" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "approval_asked_on" }, label: { en: "Approval asked", ar: "طُلبت الموافقة" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "approval_given_on" }, label: { en: "Approval given", ar: "تاريخ الموافقة" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "currency" }, label: { en: "Currency", ar: "العملة" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "stage" }, label: { en: "Stage", ar: "المرحلة" } },
    { target: { kind: "enumValue", objectType: "supply.PurchaseOrder", property: "stage", value: "draft" }, label: { en: "Draft", ar: "مسودة" } },
    { target: { kind: "enumValue", objectType: "supply.PurchaseOrder", property: "stage", value: "pending" }, label: { en: "Pending", ar: "بانتظار الموافقة" } },
    { target: { kind: "enumValue", objectType: "supply.PurchaseOrder", property: "stage", value: "approved" }, label: { en: "Approved", ar: "تمت الموافقة" } },
    { target: { kind: "enumValue", objectType: "supply.PurchaseOrder", property: "stage", value: "declined" }, label: { en: "Declined", ar: "مرفوض" } },
    { target: { kind: "enumValue", objectType: "supply.PurchaseOrder", property: "stage", value: "received" }, label: { en: "Received", ar: "تم الاستلام" } },
    { target: { kind: "enumValue", objectType: "supply.StepEvent", property: "step_key", value: "create" }, label: { en: "Created", ar: "أُنشئ" } },
    { target: { kind: "enumValue", objectType: "supply.StepEvent", property: "step_key", value: "bring_in" }, label: { en: "Brought in", ar: "إضافة طلب سابق" } },
    { target: { kind: "enumValue", objectType: "supply.StepEvent", property: "step_key", value: "edit" }, label: { en: "Edited", ar: "تعديل" } },
    { target: { kind: "enumValue", objectType: "supply.StepEvent", property: "step_key", value: "submit" }, label: { en: "Send for approval", ar: "إرسال للموافقة" } },
    { target: { kind: "enumValue", objectType: "supply.StepEvent", property: "step_key", value: "withdraw" }, label: { en: "Withdraw", ar: "سحب" } },
    { target: { kind: "enumValue", objectType: "supply.StepEvent", property: "step_key", value: "approve" }, label: { en: "Approve", ar: "موافقة" } },
    { target: { kind: "enumValue", objectType: "supply.StepEvent", property: "step_key", value: "decline" }, label: { en: "Decline", ar: "رفض" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "reference" }, label: { en: "Order number", ar: "رقم الطلب" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "created_by" }, label: { en: "Bought by", ar: "المشتري" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "updated_by" }, label: { en: "Updated by", ar: "آخر من عدّل" } },
    { target: { kind: "property", objectType: "supply.PurchaseOrder", property: "updated_at" }, label: { en: "Updated at", ar: "وقت آخر تعديل" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "record_ref" }, label: { en: "Order", ar: "الطلب" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "step_key" }, label: { en: "Step", ar: "الخطوة" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "step_label" }, label: { en: "Step name", ar: "اسم الخطوة" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "from_stage" }, label: { en: "From stage", ar: "من مرحلة" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "to_stage" }, label: { en: "To stage", ar: "إلى مرحلة" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "actor_id" }, label: { en: "Done by", ar: "نفّذها" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "occurred_at" }, label: { en: "Done at", ar: "وقت التنفيذ" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "product" }, label: { en: "Product", ar: "المنتج" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "units" }, label: { en: "Units", ar: "الوحدات" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "unit_cost" }, label: { en: "Cost per unit", ar: "تكلفة الوحدة" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "unit_price" }, label: { en: "Sale price per unit", ar: "سعر بيع الوحدة" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "order_total" }, label: { en: "Order cost", ar: "تكلفة الطلب" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "unit_margin" }, label: { en: "Margin per unit", ar: "هامش الوحدة" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "ordered_on" }, label: { en: "Ordered", ar: "تاريخ الطلب" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "promised_on" }, label: { en: "Promised", ar: "موعد التسليم" } },
    { target: { kind: "property", objectType: "supply.StepEvent", property: "currency" }, label: { en: "Currency", ar: "العملة" } },
    { target: { kind: "action", actionId: "supply.new_order" }, label: { en: "New order", ar: "طلب جديد" } },
    { target: { kind: "action", actionId: "supply.bring_in" }, label: { en: "Bring in a past order", ar: "إضافة طلب سابق" } },
    { target: { kind: "action", actionId: "supply.edit" }, label: { en: "Edit", ar: "تعديل" } },
    { target: { kind: "action", actionId: "supply.submit" }, label: { en: "Send for approval", ar: "إرسال للموافقة" } },
    { target: { kind: "action", actionId: "supply.withdraw" }, label: { en: "Withdraw", ar: "سحب" } },
    { target: { kind: "action", actionId: "supply.approve" }, label: { en: "Approve", ar: "موافقة" } },
    { target: { kind: "action", actionId: "supply.decline" }, label: { en: "Decline", ar: "رفض" } },
  ],
})
