import { expect, test } from "bun:test"
import { csvHeader, planReceivables } from "../exact/receivables-import.ts"
import { digest } from "../exact/work-items.ts"
import type { CellRow, WorkContext } from "../exact/work-items.ts"

const fixed = {
  source_system: "Bank",
  source_ref: "BANK-1",
  order_ref: "ORD-1",
  customer: "Beacon Foods",
  account_ref: "Operating",
  currency: "USD",
}

const row = (id: string, values: Record<string, unknown>, state = ""): CellRow => ({
  id,
  version: 1,
  state,
  values,
})

function context(orders: CellRow[] = [], credits: CellRow[] = [], statements: CellRow[] = []): WorkContext {
  const rows: Record<string, CellRow[]> = {
    "receivables.Receivable": orders,
    "receivables.BuyerReport": [],
    "receivables.BankCredit": credits,
    "receivables.CreditSource": statements,
  }
  return {
    actor: "reviewer",
    clock:{date:"2025-01-10",timezone:"UTC",asOf:"2025-01-10T09:00:00.000Z"},
    roles: ["reviewer"],
    practice: false,
    read: async objectType => rows[objectType] ?? [],
  }
}

function order() {
  return row("ORD-1", {
    order_ref: "ORD-1",
    customer: "Beacon Foods",
    account_ref: "Operating",
    currency: "USD",
  }, "open")
}

function creditLine(version: number, amount: string) {
  return ["credit", "ORD-1", "Beacon Foods", "Operating", "USD", amount, "BANK-1", "Bank", String(version),
    "2025-01-02", "2025-01-02T09:00:00Z"].join(",")
}

test("statement observation follows the business timezone and the host clock", async () => {
  const work = context([order()])
  work.clock = {date:"2025-01-03",timezone:"Asia/Tokyo",asOf:"2025-01-02T15:00:00.000Z"}
  const preview = async (when:string) => {
    const line = creditLine(1,"100.00").replace("2025-01-02,2025-01-02T09:00:00Z","2025-01-03,"+when)
    return (await planReceivables(work,[csvHeader,line].join("\n"),false))[0]!
  }
  expect((await preview("2025-01-02T15:00:00Z")).status).toBe("Ready")
  expect((await preview("2025-01-02T14:59:59Z")).status).toBe("Held")
  expect((await preview("2025-01-02T15:00:01Z")).status).toBe("Held")
  delete work.clock
  expect((await preview("2025-01-02T15:00:00Z")).status).toBe("Held")
})

test("rejects physical lines that split a quoted CSV record", async () => {
  const input = [
    csvHeader,
    'order,ORD-1,Beacon Foods,Operating,USD,100.00,,,,,"customer\n',
    'order,ORD-2,Other Foods,Operating,USD,200.00,,,,,",extra',
  ].join("\n")

  await expect(planReceivables(context(), input, false)).rejects.toThrow("one line per record")
})

test("an unchanged earlier statement version does not block a corrected version", async () => {
  const fields = {
    credit_code: "credit-" + (await digest(["Bank", "BANK-1", "1"])).slice(0, 40),
    source_version: 1,
    direction: "credit",
    amount_minor: 10_000,
    booking_date: "2025-01-02",
    observed_at: "2025-01-02T09:00:00Z",
  }
  const old = row("credit-v1", { ...fields, ...fixed, digest: await digest([fixed, fields]) }, "current")
  const statement = row("source-1", {
    source_system: "Bank",
    source_ref: "BANK-1",
    current_credit_code: fields.credit_code,
    current_version: 1,
  })
  const contextWithCurrent = context([order()], [old], [statement])
  const input = [csvHeader, creditLine(1, "100.00"), creditLine(2, "110.00")].join("\n")

  const entries = await planReceivables(contextWithCurrent, input, false)

  expect(entries).toHaveLength(2)
  expect(entries[0]).toMatchObject({ status: "Unchanged", line: "2" })
  expect(entries[1]).toMatchObject({ status: "Ready", line: "3", command: { action: "receivables.correct_credit" } })
})
