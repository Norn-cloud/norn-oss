import { numeral } from "./work-form.ts"
import { minorUnits, money } from "./work-items.ts"
import { personWord } from "./work-words.ts"
import type { Command, Fact, Offer, RefusalStatus, WorkAdapter, WorkContext, WorkHighlight, WorkItem, WorkList } from "./work-items.ts"

type Row = Awaited<ReturnType<WorkContext["read"]>>[number]

function value(row: Row, key: string): unknown {
  return row.values[key]
}

function text(input: unknown): string {
  return typeof input === "string" ? input.trim() : ""
}

function amount(input: unknown): string | undefined {
  if (typeof input === "number" && Number.isFinite(input)) input = String(input)
  if (typeof input !== "string") return undefined
  const raw = numeral(input)
  if (!/^(?:0|[1-9]\d{0,6})(?:\.\d{1,2})?$/.test(raw)) return undefined
  const [whole = "0", fraction = ""] = raw.split(".")
  const cents = BigInt(whole) * 100n + BigInt((fraction + "00").slice(0, 2))
  if (cents > 100000000n) return undefined
  return (BigInt(whole)).toString() + "." + (BigInt((fraction + "00").slice(0, 2))).toString().padStart(2, "0")
}

const limit = 100000000n

function balance(input: unknown, currency: string): bigint | undefined {
  const minor = minorUnits(input, currency)
  return minor === undefined || minor < 0n || minor > limit ? undefined : minor
}

function recordedVariance(input: unknown, currency: string): bigint | undefined {
  const minor = minorUnits(input, currency)
  return minor === undefined || minor < -limit || minor > limit ? undefined : minor
}

function person(id: string, context: WorkContext) {
  const handle = id.replace(/^user:/,"")
  return context.assignees?.find(member => member.id === id || member.id === handle)?.name ?? personWord(id, context.names, context.locale)
}

const refusals: Readonly<Record<string, readonly [RefusalStatus, string]>> = {
  missing_reference: ["invalid", "A required reference is missing. Check the till and its assigned cashier, then try again."],
  shift_not_closed: ["stale", "This shift is still in progress. Refresh to see its current step."],
  shift_not_open: ["stale", "This shift is no longer open for a count. Refresh to see its current step."],
  shift_not_counted: ["stale", "No count is waiting for review on this shift. Refresh to see its current step."],
  shift_not_reconciled: ["stale", "The count has not been reviewed yet. Refresh to see its current step."],
  stale_count: ["stale", "The shift changed. Refresh and review the current count."],
  not_assigned_cashier: ["denied", "Only the assigned cashier can submit this count."],
  cashier_cannot_reconcile: ["denied", "The assigned cashier cannot review or close their own count. A supervisor must do it."],
}
const refusal = (code: string) => code.startsWith("treasury.") ? refusals[code.slice(9)] : undefined

function state(row: Row): string {
  const selected = row.state || value(row, "status")
  return typeof selected === "string" ? selected : ""
}

function action(
  actionId: string,
  ids: Record<string, string>,
  input: Record<string, string | number | boolean> = {},
): Command {
  return { action: "treasury." + actionId, ids, input }
}

function registerOffer(context: WorkContext): Offer {
  return {
    action: "treasury.register_account",
    id: "register-till",
    label: "Set up a till",
    consequence: "Creates the Main till and assigns the cashier who will count it.",
    field: "Assigned cashier",
    ...(context.assignees ? {choices: context.assignees.map(person => ({ ...person }))} : {}),
    command: cashier => action("register_account", { account: "main-till" }, {
      resource_code: "Main till",
      account_kind: "cash_till",
      currency: "USD",
      assigned_cashier_id: text(cashier),
    }),
  }
}

function activeOffers(account: Row, count: Row | undefined, review: Row | undefined, currency: string, context: WorkContext): Offer[] {
  const shift = value(account, "shift_number")
  if (typeof value(account, "resource_code") !== "string" || typeof shift !== "number") return []
  const key = account.id + "-" + shift
  const assigned = value(account, "assigned_cashier_id")
  const isCashier = context.roles.includes("cashier") && context.actor === assigned
  const isSupervisor = context.roles.includes("supervisor") && context.actor !== assigned
  if (state(account) === "closed" && isSupervisor) {
    const steps: Offer[] = [{
      action: "treasury.open_shift",
      id: "open-shift",
      label: "Open shift",
      consequence: "Records the starting float and creates a new count for this shift.",
      field: "Starting float in " + currency,
      guarded: true,
      command: raw => {
        const expected_balance = amount(raw)
        if (!expected_balance) throw Error("Enter an amount in " + currency + " with up to two decimal places")
        return action("open_shift", { account: account.id }, { expected_balance, previous_shift: shift })
      },
    }]
    if (review && value(account, "closed_by") === context.actor) steps.push({
      action: "treasury.close_shift",
      id: "closing-receipt",
      label: "Retrieve closing receipt",
      consequence: "Look up the original receipt for closing shift " + shift + ".",
      recovery: true,
      command: () => action("close_shift", { account: account.id, review: review.id }),
    })
    return steps
  }
  if (state(account) === "open" && isCashier) {
    return [{
      action: "treasury.submit_count",
      id: "submit-count",
      label: "Submit count",
      consequence: "Records the cash observed by the assigned cashier. The expected float remains hidden.",
      field: "Cash counted in " + currency,
      guarded: true,
      command: raw => {
        const counted_amount = amount(raw)
        if (!counted_amount) throw Error("Enter an amount in " + currency + " with up to two decimal places")
        return action("submit_count", {
          account: account.id,
          count: "count-" + key,
        }, { counted_amount, shift_number: shift })
      },
    }]
  }
  if (state(account) === "counted" && isSupervisor && count) {
    if (balance(value(count, "counted_amount"), currency) === undefined ||
        balance(value(account, "expected_balance"), currency) === undefined) return []
    return [{
      action: "treasury.reconcile_count",
      id: "reconcile-count",
      label: "Review count",
      consequence: "Compares the cashier’s count with the protected opening float and records a variance.",
      command: () => action("reconcile_count", {
        account: account.id,
        count: count.id,
        review: "review-" + key,
        variance: "variance-" + key,
      }),
    }]
  }
  if (state(account) === "reconciled" && isSupervisor && review) {
    return [{
      action: "treasury.close_shift",
      id: "close-shift",
      once: true,
      label: "Close shift",
      consequence: "Closes the shift using the reconciled count. The decision remains in history.",
      command: () => action("close_shift", { account: account.id, review: review.id }),
    }]
  }
  return []
}

function item(account: Row, counts: Row[], reviews: Row[], variances: Row[], context: WorkContext): WorkItem {
  const accountCode = value(account, "resource_code")
  const currency = value(account, "currency")
  if (currency !== "USD" && currency !== "EGP") throw Error("Missing till currency")
  const cashier = text(value(account, "assigned_cashier_id"))
  const shift = Number(value(account, "shift_number")) || 0
  const sameShift = (row: Row) => value(row, "account_code") === accountCode && value(row, "shift_number") === shift
  const count = counts.find(sameShift)
  const review = reviews.find(sameShift)
  const record = variances.find(sameShift)
  const canReveal = context.roles.includes("supervisor") && context.actor !== cashier && shift > 0
  const currentState = state(account)
  const reviewed = currentState === "reconciled" ? review : undefined
  const expected = canReveal ? balance(value(account, "expected_balance"), currency) : undefined
  const observed = canReveal ? balance(value(count ?? account, "counted_amount"), currency) : undefined
  const recorded = canReveal && reviewed && record ? recordedVariance(value(record, "variance_amount"), currency) : undefined
  const difference = recorded ?? (expected !== undefined && observed !== undefined ? observed - expected : undefined)
  const failed = reviewed?.values.outcome === "failed"
  const passed = reviewed?.values.outcome === "passed"
  const title = text(accountCode) || account.id
  const status = currentState === "closed" ? shift > 0 ? "Closed" : "Ready for a first shift"
    : currentState === "open" ? "Waiting for count"
      : currentState === "counted" ? "Count ready for review"
        : failed ? "Variance"
          : passed ? "Balanced"
            : currentState === "reconciled" ? "Reviewed"
              : "Status unavailable"
  const tone = currentState === "counted" ? "amber" as const : failed ? "rose" as const : passed ? "emerald" as const : "indigo" as const
  const outcome = review?.values.outcome === "failed" ? "Count differs from opening float"
    : review?.values.outcome === "passed" ? "Count matches opening float" : "Recorded"
  const varianceTone = difference === undefined ? undefined : difference === 0n ? "emerald" as const : "rose" as const
  const differenceLabel = recorded !== undefined ? "Recorded variance" : "Calculated difference"
  const shiftFact = shift > 0 ? [{ id: "shift", label: "Shift", value: String(shift), from: { how: "same" as const, fields: ["shift_number"] } }] : []
  const facts: Fact[] = [
    { id: "currency", label: "Currency", value: currency, from: { how: "same", fields: ["currency"] } },
    ...shiftFact,
    { id: "cashier", label: "Assigned cashier", value: person(cashier, context) || "Unassigned", from: { how: "same", fields: ["assigned_cashier_id"] } },
    ...(expected !== undefined ? [{ id: "expected", label: "Opening float", value: money(expected, currency), reading: "Till · shift " + shift }] : []),
    ...(observed !== undefined ? [{ id: "counted", label: "Count submitted", value: money(observed, currency), reading: "Cash count · shift " + shift }] : []),
    ...(difference !== undefined ? [{ id: "variance", label: differenceLabel, value: money(difference, currency, true),
      ...(recorded !== undefined ? { reading: "Variance record · shift " + shift } : {}) }] : []),
    ...(review ? [{ id: "reconciler", label: "Reconciler", value: person(text(value(review, "reconciler_principal")), context) || "Recorded" }] : []),
    ...(review ? [{ id: "outcome", label: "Outcome", value: outcome }] : []),
  ]
  const amounts: WorkHighlight[] = [
    ...(expected !== undefined ? [{ id: "expected", label: "Expected", value: money(expected, currency), money: true }] : []),
    ...(observed !== undefined ? [{ id: "counted", label: "Counted", value: money(observed, currency), money: true }] : []),
    ...(difference !== undefined ? [{ id: "variance", label: differenceLabel, value: money(difference, currency, true), tone: varianceTone!, money: true }] : []),
  ]
  const highlights: WorkHighlight[] = amounts.length ? amounts : [
    { id: "currency", label: "Currency", value: currency },
    ...shiftFact,
    ...(review ? [{ id: "outcome", label: "Outcome", value: outcome, tone: review.values.outcome === "failed" ? "rose" as const
      : review.values.outcome === "passed" ? "emerald" as const : "neutral" as const }] : []),
  ]
  const progress = currentState === "open" ? [
    { id:"opening", label:"Opening", state:"done" as const },
    { id:"count", label:"Count", state:"current" as const },
    { id:"review", label:"Review", state:"upcoming" as const },
    { id:"close", label:"Close", state:"upcoming" as const },
  ] : currentState === "counted" ? [
    { id:"opening", label:"Opening", state:"done" as const },
    { id:"count", label:"Count", state:"done" as const },
    { id:"review", label:"Review", state:"current" as const },
    { id:"close", label:"Close", state:"upcoming" as const },
  ] : currentState === "reconciled" ? [
    { id:"opening", label:"Opening", state:"done" as const },
    { id:"count", label:"Count", state:"done" as const },
    { id:"review", label:"Review", state:"done" as const },
    { id:"close", label:"Close", state:"current" as const },
  ] : currentState === "closed" ? [
    { id:"opening", label:"Opening", state:"current" as const },
    { id:"count", label:"Count", state:"upcoming" as const },
    { id:"review", label:"Review", state:"upcoming" as const },
    { id:"close", label:"Close", state:"upcoming" as const },
  ] : []
  const reveals = canReveal ? [
    ...(account.revealable?.includes("expected_balance") ? [{
      label: "Reveal opening float",
      objectType: "treasury.CashAccount",
      id: account.id,
      version: account.version,
      property: "expected_balance",
    }] : []),
    ...(count?.revealable?.includes("counted_amount") ? [{
      label: "Reveal submitted count",
      objectType: "treasury.CashCount",
      id: count.id,
      version: count.version,
      property: "counted_amount",
    }] : []),
    ...(reviewed && record?.revealable?.includes("variance_amount") ? [{
      label: "Reveal recorded variance",
      objectType: "treasury.CountVariance",
      id: record.id,
      version: record.version,
      property: "variance_amount",
    }] : []),
  ] : []
  return {
    id: account.id,
    version: account.version,
    title,
    amount: expected !== undefined ? money(expected, currency) : observed !== undefined ? money(observed, currency) : "",
    amountDetailOnly:true,
    status,
    tone,
    owner: currentState === "open" ? person(cashier, context) : "Supervisor",
    reason: currentState === "counted" ? "A different supervisor must compare the submitted count with the protected opening float."
      : currentState === "open" ? "The assigned cashier can submit one observed count."
        : currentState === "closed" ? "A supervisor can open the next shift."
          : failed ? "The count differs from the opening float. A supervisor can close the shift; the variance stays in history."
            : currentState === "reconciled" ? "A supervisor can close the reviewed shift."
            : "The shift state is unavailable.",
    contributions: {
      ...(["open","counted","reconciled"].includes(currentState) ? { shifts: "" } : {}),
      ...(currentState === "counted" ? { review: "" } : {}),
    },
    attention: (currentState === "closed" && shift === 0 && context.roles.includes("supervisor")) ||
      currentState === "counted" || currentState === "reconciled" ||
      (currentState === "open" && cashier === context.actor),
    facts,
    highlights,
    progress,
    ...(reveals.length ? { reveals } : {}),
    history: [
      ...(currentState === "closed" && shift > 0 ? [{ label: "Shift closed", value: "Shift " + shift,
        by: person(text(value(account,"closed_by")), context) }] : []),
      ...(review ? [{ label: "Count reviewed", value: outcome,
        by: person(text(value(review, "reconciler_principal")), context) }] : []),
      ...(count ? [{ label: "Count submitted", value: observed !== undefined ? "" : "Count recorded",
        ...(observed !== undefined ? { amount: money(observed, currency) } : {}), by: person(cashier, context) }] : []),
      ...(shift > 0 ? [{ label: "Shift opened", value: "Opening float recorded" }] : []),
    ],
    offers: activeOffers(account, count, review, currency, context),
  }
}

const setupActions = ["register_account"] as const

export const cashCount: WorkAdapter = {
  id: "cash-count",
  namespace: "treasury",
  roles: ["cashier", "supervisor"],
  origins: { setup: setupActions },
  actions: [
    ...setupActions.map(action => "treasury." + action),
    "treasury.open_shift",
    "treasury.submit_count",
    "treasury.reconcile_count",
    "treasury.close_shift",
  ],
  refusalMessage: code => refusal(code)?.[1],
  refusalStatus: code => refusal(code)?.[0],
  async load(context: WorkContext): Promise<WorkList> {
    const [accounts, counts, reviews, variances] = await Promise.all([
      context.read("treasury.CashAccount"),
      context.read("treasury.CashCount"),
      context.read("treasury.CountReview"),
      context.read("treasury.CountVariance"),
    ])
    const visible = accounts.filter(account => account.state !== "retired")
    const rows = visible.map(account => item(account, counts, reviews, variances, context))
    const supervisor = context.roles.includes("supervisor")
    const setup = supervisor && !!context.assignees?.length
    const offers = !visible.length && setup ? [registerOffer(context)] : []
    const setupMessage = !supervisor ? "A supervisor must assign a cashier to a till first."
      : !context.assignees ? "Cashier membership couldn’t be confirmed. Refresh before setting up a till."
      : !setup ? "Assign the cashier role to another current company member in Studio, then refresh."
      : "Set up a cash till to start a shift."
    return {
      rows,
      metrics: [
        { id: "shifts", label: "Open tills", value: String(rows.filter(row => "shifts" in row.contributions).length) },
        { id: "review", label: "Needs review", value: String(rows.filter(row => "review" in row.contributions).length) },
      ],
      empty: !visible.length ? setupMessage : "No cash till needs attention.",
      offers,
    }
  },
}
