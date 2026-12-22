import { describe, expect, test } from "bun:test"
import { cashCount } from "../exact/cash-count.ts"
import type { CellRow, WorkContext } from "../exact/work-items.ts"

function context(actor: string, roles: string[], rows: Record<string, CellRow[]>): WorkContext {
  return {
    actor,
    roles,
    practice: false,
    assignees: [{ id: "cashier", name: "Cashier" }],
    read: async objectType => rows[objectType] ?? [],
  }
}

const account = (state: string, assigned = "cashier"): CellRow => ({
  id: "main-till",
  version: 3,
  state,
  values: {
    resource_code: "Main till",
    currency: "USD",
    assigned_cashier_id: assigned,
    shift_number: 1,
  },
})

const count = (revealed: boolean): CellRow => ({
  id: "count-1",
  version: 1,
  state: "",
  values: revealed ? { account_code: "Main till", shift_number: 1, counted_amount: "995.00" }
    : { account_code: "Main till", shift_number: 1 },
  revealable: revealed ? [] : ["counted_amount"],
})

const review: CellRow = {
  id: "review-1",
  version: 1,
  state: "",
  values: { account_code: "Main till", shift_number: 1, outcome: "failed", reconciler_principal: "supervisor" },
}

describe("cash count work adapter", () => {
  test("sets up a till with a business cashier handle", async () => {
    const list = await cashCount.load(context("supervisor", ["supervisor"], {}))
    expect(list.offers[0]?.action).toBe("treasury.register_account")
    expect(list.offers[0]?.command("cashier")).toEqual({
      action: "treasury.register_account",
      ids: { account: "main-till" },
      input: {
        resource_code: "Main till",
        account_kind: "cash_till",
        currency: "USD",
        assigned_cashier_id: "cashier",
      },
    })
  })

  test("keeps expected float hidden and gives only the assigned cashier a count action", async () => {
    const rows = { "treasury.CashAccount": [{ ...account("open"), revealable: ["expected_balance"] }] }
    const assigned = await cashCount.load(context("cashier", ["cashier"], rows))
    expect(assigned.rows[0]?.reveals).toBeUndefined()
    expect(assigned.rows[0]?.attention).toBe(true)
    expect(assigned.rows[0]?.offers[0]?.action).toBe("treasury.submit_count")
    expect(assigned.rows[0]?.offers[0]?.command("995.5")).toEqual({
      action: "treasury.submit_count",
      ids: { account: "main-till", count: "count-main-till-1" },
      input: { counted_amount: "995.50", shift_number: 1 },
    })
    expect(assigned.rows[0]?.offers[0]?.command("1,250.00")).toMatchObject({ input: { counted_amount: "1250.00" } })
    expect(() => assigned.rows[0]?.offers[0]?.command("1,25.00")).toThrow("Enter an amount in USD with up to two decimal places")

    const other = await cashCount.load(context("someone-else", ["cashier"], rows))
    expect(other.rows[0]?.offers).toEqual([])
  })

  test("requests audited reveals before offering reconciliation, then requires review before close", async () => {
    const hidden = {
      "treasury.CashAccount": [{ ...account("counted"), revealable: ["expected_balance"] }],
      "treasury.CashCount": [count(false)],
    }
    const pending = await cashCount.load(context("supervisor", ["supervisor"], hidden))
    expect(pending.rows[0]?.reveals).toEqual([
      { label: "Reveal opening float", objectType: "treasury.CashAccount", id: "main-till", version: 3, property: "expected_balance" },
      { label: "Reveal submitted count", objectType: "treasury.CashCount", id: "count-1", version: 1, property: "counted_amount" },
    ])
    expect(pending.rows[0]?.offers).toEqual([])

    const revealed = await cashCount.load(context("supervisor", ["supervisor"], {
      ...hidden,
      "treasury.CashAccount": [{ ...account("counted"), values: { ...account("counted").values, expected_balance: "1000.00" } }],
      "treasury.CashCount": [count(true)],
    }))
    expect(revealed.rows[0]?.facts).toContainEqual(expect.objectContaining({ label: "Calculated difference", value: "−$5.00" }))
    expect(revealed.rows[0]?.offers[0]?.action).toBe("treasury.reconcile_count")
    expect(revealed.rows[0]?.offers[0]?.command("")).toEqual({
      action: "treasury.reconcile_count",
      ids: { account: "main-till", count: "count-1", review: "review-main-till-1", variance: "variance-main-till-1" },
      input: {},
    })

    const closed = await cashCount.load(context("supervisor", ["supervisor"], {
      "treasury.CashAccount": [{ ...account("reconciled"), values: { ...account("reconciled").values, expected_balance: "1000.00" } }],
      "treasury.CountReview": [review],
    }))
    expect(closed.rows[0]?.offers[0]?.action).toBe("treasury.close_shift")
    expect(closed.rows[0]?.offers[0]?.command("")).toEqual({
      action: "treasury.close_shift",
      ids: { account: "main-till", review: "review-1" },
      input: {},
    })
  })

  test("cash amounts use the account currency and joins use the stored till code", async () => {
    const till = account("counted"), submitted = count(true)
    Object.assign(till.values, { resource_code:"Main till ", currency:"EGP", expected_balance:"1000.00" })
    submitted.values.account_code = till.values.resource_code
    const rows = { "treasury.CashAccount":[till], "treasury.CashCount":[submitted] }
    const supervisor = context("reviewer",["supervisor"],rows)
    const result = (await cashCount.load(supervisor)).rows[0]!
    expect(result.amount).toBe("EGP\u00a01,000.00")
    expect(result.facts).toContainEqual(expect.objectContaining({ label:"Calculated difference", value:"−EGP\u00a05.00" }))
    expect(result.offers[0]?.action).toBe("treasury.reconcile_count")
    till.state = "open"
    const cashier = context("cashier",["cashier"],rows)
    expect((await cashCount.load(cashier)).rows[0]?.offers[0]?.field).toBe("Cash counted in EGP")
    till.state = "closed"
    expect((await cashCount.load(supervisor)).rows[0]?.offers[0]?.field).toBe("Starting float in EGP")
  })

  test("a closing receipt can only be requested by the person who closed that shift", async () => {
    const row = account("closed")
    row.values.closed_by = "supervisor"
    const rows = { "treasury.CashAccount": [row], "treasury.CountReview": [review] }
    const original = await cashCount.load(context("supervisor", ["supervisor"], rows))
    const other = await cashCount.load(context("another", ["supervisor"], rows))
    expect(original.rows[0]?.offers.find(o => o.recovery)?.command("")).toEqual({
      action: "treasury.close_shift", ids: { account: "main-till", review: "review-1" }, input: {},
    })
    expect(other.rows[0]?.offers.some(o => o.recovery)).toBe(false)
  })

  test("supervisor opens a new shift with a starting balance", async () => {
    const list = await cashCount.load(context("supervisor", ["supervisor"], {
      "treasury.CashAccount": [account("closed")],
    }))
    expect(list.rows[0]?.offers[0]?.action).toBe("treasury.open_shift")
    expect(list.rows[0]?.offers[0]?.command("1000")).toEqual({
      action: "treasury.open_shift",
      ids: { account: "main-till" },
      input: { expected_balance: "1000.00", previous_shift: 1 },
    })
    expect(() => list.rows[0]?.offers[0]?.command("$1000.00")).toThrow()
  })
})
