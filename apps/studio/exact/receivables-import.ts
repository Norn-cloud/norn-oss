import { businessDay, currencyDigits, dayLabel, digest, isCurrency, minorUnits, money } from "./work-items.ts"
import type { CellRow, Command, ImportRow, WorkContext } from "./work-items.ts"
import type { ReviewDataType } from "./review.ts"
import { areaText, joined, type Say } from "./area-text.ts"
import type { messages } from "./receivables-ar.ts"

type Message = keyof typeof messages
type Speak = Say<Message>

export const receivableColumns: readonly { key: string; label: string; dataType?: ReviewDataType; example: string }[] = [
  { key: "record", label: "Record type", dataType: "Text", example: "order" },
  { key: "order", label: "Order reference", dataType: "Reference", example: "ORD-1045" },
  { key: "customer", label: "Customer", dataType: "Text", example: "Beacon Foods" },
  { key: "account", label: "Account reference", dataType: "Reference", example: "Operating" },
  { key: "currency", label: "Currency", dataType: "Text", example: "USD" },
  { key: "amount", label: "Amount", dataType: "Money", example: "48200.00" },
  { key: "reference", label: "Source reference", dataType: "Reference", example: "" },
  { key: "source", label: "Source system", dataType: "Text", example: "" },
  { key: "version", label: "Source version", dataType: "Number", example: "" },
  { key: "booked", label: "Booking date", dataType: "Date", example: "" },
  { key: "observed", label: "Observed at (UTC)", example: "" },
]
export const csvHeader = receivableColumns.map(column => column.key).join(",")
export const sampleOrder = receivableColumns.map(column => column.example).join(",")
export const sampleControl = "order,ORD-1046,Hill Market,Operating,USD,1200.00,,,,,"
export const sampleReport = "report,ORD-1045,,,USD,20000.00,DEP-8841,,,,"
export const sampleCredit = "credit,ORD-1045,Beacon Foods,Operating,USD,20000.00,DEP-8841,Statement,1,2026-01-06,2026-01-06T09:00:00Z"

function csvRow(say: Speak, line: string) {
  const values: string[] = []
  let field = "", quoted = false, closed = false
  for (let i = 0; i < line.length; i++) {
    const c = line[i]!
    if (quoted) {
      if (c !== '"') field += c
      else if (line[i+1] === '"') { i++; field += '"' }
      else { quoted = false; closed = true }
    } else if (c === ",") { values.push(field.trim()); field = ""; closed = false }
    else if (!closed && c === '"' && !field) quoted = true
    else if (closed || c === '"') throw Error(say("Check the quotation marks."))
    else field += c
  }
  values.push(field.trim())
  if (quoted || values.length !== receivableColumns.length)
    throw Error(say("Use all {count} columns in the template, in this order: {columns}.", { count: String(receivableColumns.length), columns: csvHeader }))
  if (values.some(v => /[\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/.test(v) || new TextEncoder().encode(v).length > 120))
    throw Error(say("Use short, single-line values."))
  return values
}

function minor(say: Speak, value: string, currency: string) {
  const digits = currencyDigits(currency)
  const amount = /^(0|[1-9]\d{0,10})(\.\d{1,4})?$/.test(value) ? minorUnits(value, currency) : undefined
  if (amount === undefined) throw Error(digits
    ? say("Use a positive {currency} amount with up to {digits} decimals.", { currency, digits: String(digits) })
    : say("Use a positive {currency} amount with no decimals.", { currency }))
  if (amount <= 0n || amount > 10000000000n) throw Error(say("Amount outside the supported range."))
  return Number(amount)
}

function instant(say: Speak, date: string, time: string, clock: WorkContext["clock"]) {
  if (!clock) throw Error(say("Refresh to check the business date before recording a credit."))
  if (!/^\d{4}-\d\d-\d\d$/.test(date) || !/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(time) ||
      !Number.isFinite(Date.parse(date)) || !Number.isFinite(Date.parse(time)) ||
      new Date(date).toISOString().slice(0,10) !== date || new Date(time).toISOString().replace(".000Z","Z") !== time ||
      date > businessDay(clock.timezone,new Date(time)) || date > clock.date || Date.parse(time) > Date.parse(clock.asOf)) throw Error(say("Check the booking date and UTC observation time."))
  return time
}

const kinds: Readonly<Record<string, Message>> = {
  order: "Order", report: "Buyer report", credit: "Statement credit", debit: "Statement debit",
}
const facts = (language: string | undefined, ...pairs: readonly (readonly [string, string])[]) =>
  pairs.filter(([, value]) => value).map(([label, value]) => joined(language, label, value)).join("\n")

const matches = (row: CellRow, fields: Command["input"]) =>
  Object.entries(fields).every(([key, value]) => row.values[key] === value)
const read = (rows: CellRow[], key: string) => new Map(rows.map(row => [String(row.values[key]),row]))

export async function planReceivables(context: WorkContext, source: string, sample: boolean): Promise<ImportRow[]> {
  const say = await areaText<Message>(context.locale ?? "en", () => import("./receivables-ar.ts"))
  const collector = context.roles.includes("collector"), reviewer = context.roles.includes("reviewer")
  if (sample) {
    if (!context.practice || (!collector && !reviewer)) throw Error("Sample unavailable")
    source = [csvHeader,...(collector ? [sampleOrder,sampleControl,sampleReport] : [sampleCredit])].join("\n")
  }
  const lines = source.replace(/^\ufeff/,"").trimEnd().split(/\r?\n/)
  if (lines[0] !== csvHeader || lines.length < 2 || lines.length > 251) throw Error("Invalid CSV")
  if (lines.some(line => line.includes("\r") || line.split('"').length % 2 === 0))
    throw Error("Use one line per record and close every quotation mark.")
  const [orders, reports, credits, statements] = await Promise.all([
    context.read("receivables.Receivable"), collector ? context.read("receivables.BuyerReport") : [],
    context.read("receivables.BankCredit"), context.read("receivables.CreditSource"),
  ])
  const byOrder = read(orders,"order_ref"), byCredit = read(credits,"credit_code")
  const bySource = new Map(statements.map(s => [JSON.stringify([s.values.source_system,s.values.source_ref]),s]))
  const byReport = read(reports, "report_code")
  const seen = new Set<string>()
  const planned = new Set<string>()
  const entries: ImportRow[] = []
  for (const [i, line] of lines.slice(1).entries()) {
    const entry: ImportRow = { line: String(i+2), label: say("Row {line}", { line: String(i+2) }), status: "Held", reason: "" }
    entries.push(entry)
    const ready = (action: string, ids: Command["ids"], input: Command["input"], reason: string) => {
      entry.status = "Ready"
      entry.reason = reason
      entry.command = { action: "receivables." + action, ids, input }
    }
    const duplicate = () => { entry.status = "Unchanged"; entry.reason = say("Already recorded.") }
    try {
      const [kind,order,customer,account,currency,raw,reference,system,version,booked,observed] =
        csvRow(say, line!) as [string,string,string,string,string,string,string,string,string,string,string]
      if ((!collector || !["order","report"].includes(kind)) && (!reviewer || !["credit","debit"].includes(kind)))
        throw Error(collector === reviewer ? say("Use order, report, credit or debit as the record type.")
          : collector ? say("Use order or report as the record type. A reviewer imports statement credits and debits.")
            : say("Use credit or debit as the record type. A collector imports orders and buyer reports."))
      if (!/^[A-Za-z0-9][A-Za-z0-9_-]{0,47}$/.test(order)) throw Error(say("Check the order reference."))
      const title = [order, say(kinds[kind]!)]
      entry.label = joined(context.locale, ...title)
      entry.detail = facts(context.locale, [say("Customer"),customer],[say("Account"),account],[say("Reference"),reference],[say("Source"),system],
        [say("Version"),/^[1-9]\d{0,8}$/.test(version) ? "v" + version : version],[say("Booked"),dayLabel(booked,context.locale)])
      if (!isCurrency(currency)) throw Error(say("Use a three-letter currency code such as USD or EGP."))
      const amount = minor(say, raw, currency)
      entry.label = joined(context.locale, ...title, money(amount, currency))
      const current = byOrder.get(order)
      if (kind === "order") {
        if (!customer || !account || reference || system || version || booked || observed) throw Error(say("Check the customer and account columns."))
        const input = { order_ref: order, customer, account_ref: account, currency, amount_minor: amount }
        if (current) {
          if (!matches(current,input)) throw Error(say("This order already has different details."))
          duplicate()
        } else {
          ready("open_receivable", { receivable: order }, input, say("Open order for {customer}.", { customer }))
          planned.add(order)
          byOrder.set(order,{ id: order, version: 1, state: "open", values: input })
        }
        continue
      }
      if (planned.has(order)) entry.afterOrder = order
      if (!current) throw Error(say("Order not found. Correct the order reference or import the order first."))
      if (!reference) throw Error(say("Enter the original reference."))
      if (kind === "report") {
        if (customer || account || system || version || booked || observed) throw Error(say("Only the order, currency, amount and report reference are needed."))
        if (current.values.currency !== currency) throw Error(say("The currency does not match this order."))
        const code = "report-" + (await digest([order,reference])).slice(0,40)
        const input = { report_code: code, reported_minor: amount, report_reference: reference }
        const report = byReport.get(code)
        if (report) {
          if (!matches(report,{ ...input, order_ref: order })) throw Error(say("This report already has a different amount."))
          duplicate()
        } else if (seen.has(code)) throw Error(say("Repeated report in this file."))
        else {
          seen.add(code)
          ready("record_report", { receivable: current.id, report: code }, input, say("Record the buyer’s claim. The balance stays unchanged."))
        }
        continue
      }
      if (!matches(current,{customer,account_ref:account,currency})) throw Error(say("The customer, account or currency does not match this order."))
      if (!system || !/^[1-9]\d{0,8}$/.test(version)) throw Error(say("Check the source and its positive version number."))
      const key = JSON.stringify([system,reference])
      const code = "credit-" + (await digest([system,reference,version])).slice(0,40)
      const source = bySource.get(key)
      const fixed = { source_system: system, source_ref: reference, order_ref: order, customer, account_ref: account, currency }
      const fields = { credit_code: code, source_version: Number(version), direction: kind, amount_minor: amount,
        booking_date: booked, observed_at: instant(say, booked,observed,context.clock) }
      const input = { ...fields, digest: await digest([fixed,fields]), entry_method: "statement_import" }
      const existing = byCredit.get(code)
      if (existing) {
        if (existing.values.digest !== input.digest) throw Error(say("This statement version has different data. Use a new version for a correction."))
        duplicate()
        continue
      } else if (seen.has(key)) throw Error(say("Import only one version of a statement entry at a time."))
      else if (source) {
        const previous = byCredit.get(String(source.values.current_credit_code))
        if (!previous || previous.state !== "current" || !matches(previous,fixed)) throw Error(say("This entry is allocated or belongs to a different order."))
        if (Number(version) <= Number(source.values.current_version)) throw Error(say("Use a newer statement version."))
        ready("correct_credit", { receivable: current.id, source: source.id, credit: previous.id, corrected: code },
          input, say("Replace v{current} with v{next} and invalidate its pending review.", { current: String(source.values.current_version), next: version }))
      } else {
        const sourceId = "source-" + (await digest([system,reference])).slice(0,40)
        ready("record_credit", { source: sourceId, credit: code }, { ...input, ...fixed },
          kind === "credit" ? say("Record this statement credit as evidence. The balance stays unchanged.")
            : say("Record this statement debit as evidence. The balance stays unchanged."))
      }
      seen.add(key)
    } catch (error) {
      entry.reason = error instanceof Error ? error.message : say("Check the row.")
    }
  }
  return entries
}
