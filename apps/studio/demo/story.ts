export const company = { id: "practice", name: "Juniper Foods", currency: "USD" }

export const people = [
  { id: "sam", name: "Sam", note: "record", roles: ["supply_buyer", "planning_planner", "planning_recorder", "staffing_viewer", "staffing_planner", "staffing_recorder", "roster_planner", "roster_payroll"] },
  { id: "kim", name: "Kim", note: "review", roles: ["supply_approver", "planning_approver", "staffing_viewer", "roster_approver", "roster_leave_approver", "roster_payroll"] },
]

type Order = { reference: string, supplier: string, product: string, units: number, cost: number, price: number,
  ordered: string, promised: string, received: string, asked: string, approved: string }

const day = (date: string, days: number) => new Date(Date.parse(date + "T00:00:00Z") + days * 86_400_000).toISOString().slice(0, 10)
const gap = (from: string, to: string) => (Date.parse(to) - Date.parse(from)) / 86_400_000

const lines = [
  { product: "Olive oil 1 L", supplier: "Cedar Oils", units: 1200, price: 600, cost: 420, later: 546, late: 7, wait: 2 },
  { product: "Chickpeas 500 g", supplier: "Field Pulses", units: 3000, price: 150, cost: 80, later: 80, late: 0, wait: 0 },
  { product: "Tahini 300 g", supplier: "Stone Mill", units: 900, price: 420, cost: 260, later: 260, late: 0, wait: 0 },
]
const placed = ["2026-08-03", "2026-09-07", "2026-10-05", "2026-11-02", "2026-11-16", "2026-12-01"]
export const orderPage = "g-supply-purchase-order"
export const priceRise = "2026-11-02"

export const suppliers = lines.map((line, row) => ({ reference: `SUP-${row + 1}`, display_name: line.supplier }))

export const orders: Order[] = lines.flatMap((line, row) => placed.map((ordered, column) => {
  const risen = ordered >= priceRise, promised = day(ordered, 10)
  return { reference: `PO-${row + 1}0${column + 1}`, supplier: line.supplier, product: line.product, units: line.units,
    cost: risen ? line.later : line.cost, price: line.price, ordered, promised,
    received: day(promised, risen ? line.late : 0), asked: ordered, approved: day(ordered, risen ? line.wait : 0) }
}))

const share = (at: number) => 1 + at * 53 % 95
export const olderOrders: Order[] = Array.from({ length: 141 }, (_, at) => {
  const line = lines[at % lines.length]!, ordered = day("2026-01-05", Math.floor(at * 1.4)), promised = day(ordered, 10)
  return { reference: `PO-${1001 + at}`, supplier: line.supplier, product: line.product, units: Math.floor(4_000_000 / line.cost * share(at) / 100), cost: line.cost, price: line.price,
    ordered, promised, received: promised, asked: ordered, approved: ordered }
})
export const costingOver = (limit: number) => [...olderOrders, ...orders].filter(order => order.units * order.cost > limit).map(order => order.reference)

export const nextOrder = { reference: "PO-107", supplier: "Cedar Oils", product: "Olive oil 1 L", units: "1200",
  unit_cost: "5.46", unit_price: "6.00", ordered_on: "2026-12-22", promised_on: "2027-01-01" }

const olive = orders.filter(order => order.supplier === "Cedar Oils")
export const answers = {
  usualMargin: olive.filter(order => order.ordered < priceRise).map(order => order.price - order.cost),
  marginAfterRise: olive.filter(order => order.ordered >= priceRise).map(order => order.price - order.cost),
  late: orders.filter(order => order.received > order.promised).map(order => order.reference),
  waited: orders.filter(order => gap(order.asked, order.approved) === 2).map(order => order.reference),
  onOrderAfterApproval: 1200 * 546,
  mostUnitsAllowed: Math.floor(4_000_000 / 546),
}

type Click = { as: string, click: string, type?: string, expect: string }
export const steps: { story: number, title: string, clicks: Click[] }[] = [
  { story: 2, title: "Open the actual orders", clicks: [
    { as: "sam", click: "work-PO-103", expect: "Cost per unit $4.20, margin $1.80, received on the promised day" },
    { as: "sam", click: "work-PO-104", expect: "Cost per unit $5.46, margin $0.54, received seven days after the promised day" } ] },
  { story: 6, title: "Try a change without saving it", clicks: [
    { as: "sam", click: "work-PO-107", expect: "The next olive oil order, still a draft" },
    { as: "sam", click: "work-whatif", expect: "This would be allowed." },
    { as: "sam", click: "step-units-trigger", type: String(answers.mostUnitsAllowed + 1), expect: "This would be refused. Order cost would be $40,005.42. The limit is $40,000.00. To pass, Units can be at most 7,326." },
    { as: "sam", click: "step-units-trigger", type: String(answers.mostUnitsAllowed), expect: "This would be allowed. Units would become 7,326. Order cost and Margin per unit are named as calculated when saved." },
    { as: "sam", click: "work-overview", expect: "Units still 1,200" } ] },
  { story: 6, title: "Send it for approval", clicks: [
    { as: "sam", click: "offer-supply-submit", expect: "Send for approval. Moves this record to Pending." },
    { as: "sam", click: "work-check", expect: "Ready to confirm" },
    { as: "sam", click: "work-confirm", expect: "Stage Pending, Approval asked filled in with today, Approve shown but disabled: Needs a different person" },
    { as: "sam", click: "work-whatif", expect: "Withdraw is checked first" },
    { as: "sam", click: "what-if-action-trigger", type: "Approve", expect: "This would be refused. A different person must take this step." } ] },
  { story: 6, title: "Approve as someone else", clicks: [
    { as: "sam", click: "org-group-g-supply-step-event", expect: "Change sample person" },
    { as: "sam", click: "org-change-person", expect: "Choose who to be" },
    { as: "sam", click: "sample-kim", expect: "Choose Juniper Foods" },
    { as: "kim", click: "choose-practice", expect: "My work: PO-107 waits for Kim, Approve · Decline" },
    { as: "kim", click: "offer-supply-approve", expect: "Approve. Moves this record to Approved. Supplier: Cedar Oils" },
    { as: "kim", click: "work-check", expect: "Ready to confirm" },
    { as: "kim", click: "work-confirm", expect: "Stage Approved, Approval asked and Approval given both filled in" } ] },
  { story: 7, title: "Move back through the order's versions", clicks: [
    { as: "kim", click: "work-activity", expect: "Current, Approve, Kim. Approval given and Stage changed; Show everything opens the rest" },
    { as: "kim", click: "version-older", expect: "Earlier version, Send for approval, Sam" },
    { as: "kim", click: "version-older", expect: "Earlier version, Created, Sam" } ] },
  { story: 7, title: "See what the approval changed", clicks: [
    { as: "kim", click: "work-overview", expect: "PO-107 is Approved, Order cost $6,552.00" },
    { as: "kim", click: "work-page-g-supply-supplier", expect: "Three suppliers" },
    { as: "kim", click: "work-SUP-1", expect: "Approved and on order $6,552.00. It was $0.00 before the approval." } ] },
]

export const missing = [
  { story: 1, needs: "An inbox item for unusual margin. Orders waiting for approval are listed; unusual numbers aren't." },
  { story: 2, needs: "An explanation that names the price rise and the late deliveries as separate findings." },
  { story: 3, needs: "A process view that measures the wait between two steps. The orders carry both dates; nothing subtracts them yet." },
  { story: 4, needs: "A forecast with a range and its past error." },
  { story: 5, needs: "Options compared by the planning engine, with the broken rule named." },
  { story: 6, needs: "A copy of the company to change, compare and apply." },
  { story: 7, needs: "Activity across the company, refused attempts included, and one date for every screen." },
]
