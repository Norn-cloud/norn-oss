import { describe, expect, test } from "bun:test"
import { formField, formFields, formInput, inputSpec, referenceField, type IrType , dayEntry, majorUnits, readDay, readMoment } from "../exact/work-form.ts"

const receivables = {
  record_credit: {
    account_ref: { kind: "text", maxBytes: 120 }, amount_minor: { hi: 10000000000, kind: "int", lo: 1 },
    booking_date: { kind: "date" }, credit_code: { kind: "text", maxBytes: 120 }, currency: { kind: "currency" },
    customer: { kind: "text", maxBytes: 120 }, digest: { kind: "text", maxBytes: 128 },
    direction: { kind: "enum", values: ["credit", "debit"] }, observed_at: { kind: "instant" },
    order_ref: { kind: "text", maxBytes: 120 }, source_ref: { kind: "text", maxBytes: 120 },
    source_system: { kind: "text", maxBytes: 120 }, source_version: { hi: 999999999, kind: "int", lo: 1 },
  },
  decide_allocation: { decision: { kind: "enum", values: ["approved", "declined"] }, reason: { kind: "text", maxBytes: 120 } },
} satisfies Record<string, Record<string, IrType>>

const purchasing = { set_flag: { flagged: { kind: "bool" } } } satisfies Record<string, Record<string, IrType>>

async function treasuryCount() {
  const artifacts = await Bun.file(new URL("../../../crates/norn-checker/tests/fixtures/v2/treasury.json", import.meta.url)).json() as
    { payload: { extensions?: Record<string, { action?: { inputSchema?: Record<string, IrType> } }> } }[]
  const schema = artifacts.map(item => item.payload.extensions?.["norn.v2/1.0.0"]?.action?.inputSchema).find(Boolean)
  if (!schema) throw Error("treasury input schema missing")
  return schema
}

const synthetic = {
  weight: { kind: "quantity", amount: { scale: 3, lo: "0", hi: "500.000" }, unit: { system: "ucum", code: "kg" } },
  wait: { kind: "duration" },
  note: { kind: "option", inner: { kind: "text", maxBytes: 8 } },
  tags: { kind: "list", elem: { kind: "enum", values: ["red", "blue"] }, maxLen: 2 },
  line: { kind: "record", members: { qty: { kind: "int", lo: 1, hi: 9 }, price: { kind: "decimal", scale: 2, lo: "0", hi: "10" }, memo: { kind: "option", inner: { kind: "text", maxBytes: 20 } } } },
  extra: { kind: "json-ext" },
} satisfies Record<string, IrType>

const refusal = (run: () => unknown) => {
  try { run() } catch (error) { return (error as Error).message }
  return ""
}

describe("action form input", () => {
  test("record_credit round-trips every field to the wire values the engine decodes", () => {
    const spec = inputSpec(receivables.record_credit)
    const fields = formFields(spec)
    expect(fields.map(field => [field.key, field.kind])).toEqual([
      ["account_ref", "text"], ["amount_minor", "int"], ["booking_date", "date"], ["credit_code", "text"], ["currency", "currency"],
      ["customer", "text"], ["digest", "text"], ["direction", "enum"], ["observed_at", "instant"], ["order_ref", "text"],
      ["source_ref", "text"], ["source_system", "text"], ["source_version", "int"],
    ])
    expect(fields.find(field => field.key === "direction")?.options).toEqual([{ id: "credit", label: "Credit" }, { id: "debit", label: "Debit" }])
    expect(fields.find(field => field.key === "amount_minor")?.label).toBe("Amount minor")
    expect(fields.every(field => field.required)).toBe(true)
    const answers = {
      account_ref: " acct-1 ", amount_minor: "12,500", booking_date: "2026-12-21", credit_code: "c1", currency: "eur",
      customer: "Atlas", digest: "d".repeat(128), direction: "credit", observed_at: "2026-12-21T09:30", order_ref: "o1",
      source_ref: "s1", source_system: "bank", source_version: "\u0663",
    }
    expect(formInput(spec, answers)).toEqual({
      account_ref: "acct-1", amount_minor: 12500, booking_date: "2026-12-21", credit_code: "c1", currency: "EUR",
      customer: "Atlas", digest: "d".repeat(128), direction: "credit", observed_at: "2026-12-21T09:30:00Z", order_ref: "o1",
      source_ref: "s1", source_system: "bank", source_version: 3,
    })
    expect(formInput(spec, { ...answers, observed_at: "2026-12-21T09:30" }, { timeZone: "Africa/Cairo" }).observed_at).toBe("2026-12-21T07:30:00Z")
    expect(formInput(spec, { ...answers, observed_at: "2026-12-21T09:30:15.25+02:00" }).observed_at).toBe("2026-12-21T09:30:15.25+02:00")
  })

  test("bounds, scale, enum and size refusals name the field", () => {
    const spec = inputSpec(receivables.record_credit)
    const base = Object.fromEntries(spec.map(({ key }) => [key, "x"]))
    const good = { ...base, amount_minor: "1", booking_date: "2026-01-01", currency: "USD", direction: "debit", observed_at: "2026-01-01T00:00Z", source_version: "1" }
    expect(Object.keys(formInput(spec, good))).toHaveLength(13)
    expect(refusal(() => formInput(spec, { ...good, amount_minor: "0" }))).toBe("Enter Amount minor between 1 and 10,000,000,000")
    expect(refusal(() => formInput(spec, { ...good, amount_minor: "10000000001" }))).toStartWith("Enter Amount minor between")
    expect(refusal(() => formInput(spec, { ...good, amount_minor: "1.5" }))).toBe("Enter Amount minor as a whole number")
    expect(refusal(() => formInput(spec, { ...good, direction: "sideways" }))).toBe("Choose Direction")
    expect(refusal(() => formInput(spec, { ...good, direction: "" }))).toBe("Choose Direction")
    expect(refusal(() => formInput(spec, { ...good, customer: "" }))).toBe("Enter Customer")
    expect(refusal(() => formInput(spec, { ...good, customer: "\u00e9".repeat(61) }))).toBe("Shorten Customer to fit 120 bytes")
    expect(refusal(() => formInput(spec, { ...good, currency: "EURO" }))).toStartWith("Enter Currency as")
    expect(refusal(() => formInput(spec, { ...good, booking_date: "2026-02-30" }))).toBe("Enter Booking date as a date")
    expect(refusal(() => formInput(spec, { ...good, observed_at: "yesterday" }))).toBe("Enter Observed at as a date and time")
    expect(refusal(() => formInput(spec, { ...good, observed_at: "2026-01-01T24:00Z" }))).toBe("Enter Observed at as a date and time")
  })

  test("decide_allocation and set_flag enums and booleans", () => {
    const decide = inputSpec(receivables.decide_allocation, { decision: "Decision" })
    expect(formInput(decide, { decision: "declined", reason: "Short paid" })).toEqual({ decision: "declined", reason: "Short paid" })
    const flag = inputSpec(purchasing.set_flag)
    expect(formFields(flag)[0]).toEqual({ key: "flagged", label: "Flagged", kind: "bool", required: true, value: "" })
    expect(formInput(flag, { flagged: "false" })).toEqual({ flagged: false })
    expect(refusal(() => formInput(flag, { flagged: "" }))).toBe("Choose Flagged")
    expect(refusal(() => formInput(flag, { flagged: "yes" }))).toBe("Choose Flagged")
  })

  test("decimal from the treasury fixture keeps its scale as a string", async () => {
    const spec = inputSpec(await treasuryCount(), { counted: "Counted" })
    expect(formField("counted", spec[0]!.type, { label: "Counted", unit: "USD" })).toEqual(
      { key: "counted", label: "Counted", kind: "decimal", required: true, value: "", unit: "USD" })
    expect(formInput(spec, { counted: "1,250.5" })).toEqual({ counted: "1250.50" })
    expect(formInput(spec, { counted: "7" })).toEqual({ counted: "7.00" })
    expect(formInput(spec, { counted: "7.100" })).toEqual({ counted: "7.10" })
    expect(formInput(spec, { counted: "\u0661\u0662\u066b\u0665" })).toEqual({ counted: "12.50" })
    expect(refusal(() => formInput(spec, { counted: "7.125" }))).toBe("Enter Counted with at most 2 decimal places")
    expect(refusal(() => formInput(spec, { counted: "12,5" }))).toBe("Enter Counted as a number")
    expect(refusal(() => formInput(spec, { counted: "-1" }))).toBe("Enter Counted between 0 and 1,000,000")
    expect(refusal(() => formInput(spec, { counted: "1000000.01" }))).toBe("Enter Counted between 0 and 1,000,000")
  })

  test("quantity, duration, option, list, record and json round-trip", () => {
    const spec = inputSpec(synthetic)
    expect(formFields(spec).map(({ key, kind, required, unit }) => [key, kind, required, unit ?? ""])).toEqual([
      ["weight", "quantity", true, "kg"], ["wait", "duration", true, ""], ["note", "text", false, ""],
      ["tags", "json", true, ""], ["line", "json", true, ""], ["extra", "json", true, ""],
    ])
    expect(formFields(spec).find(field => field.key === "wait")?.code).toBe("duration")
    const answers = {
      weight: "12.5", wait: "1h 30m", note: "", tags: "[\"red\",\"blue\"]",
      line: "{\"qty\":2,\"price\":3.5,\"memo\":null}", extra: "{\"a\":[1,true]}",
    }
    expect(formInput(spec, answers)).toEqual({
      weight: "12.500", wait: "PT1H30M", note: null, tags: ["red", "blue"],
      line: { qty: 2, price: "3.50", memo: null }, extra: { a: [1, true] },
    })
    const wait = (value: string) => formInput(spec, { ...answers, wait: value }).wait
    expect([wait("PT45S"), wait("2:05"), wait("1d"), wait("90m"), wait("1.5s"), wait("0s"), wait("-PT2H")])
      .toEqual(["PT45S", "PT2H5M", "PT24H", "PT1H30M", "PT1.5S", "PT0S", "-PT2H"])
    expect(formInput(spec, { ...answers, note: "hi" }).note).toBe("hi")
    expect(refusal(() => formInput(spec, { ...answers, note: "too long!" }))).toBe("Shorten Note to fit 8 bytes")
    expect(refusal(() => formInput(spec, { ...answers, weight: "501" }))).toBe("Enter Weight between 0 and 500 kg")
    expect(refusal(() => formInput(spec, { ...answers, weight: "1.0005" }))).toBe("Enter Weight with at most 3 decimal places")
    expect(refusal(() => formInput(spec, { ...answers, wait: "soon" }))).toStartWith("Enter Wait as a duration")
    expect(refusal(() => formInput(spec, { ...answers, tags: "[\"red\",\"red\",\"blue\"]" }))).toBe("Shorten Tags to at most 2 items")
    expect(refusal(() => formInput(spec, { ...answers, tags: "[\"green\"]" }))).toBe("Choose Tags #1")
    expect(refusal(() => formInput(spec, { ...answers, tags: "red" }))).toBe("Enter Tags as valid JSON")
    expect(refusal(() => formInput(spec, { ...answers, line: "{\"qty\":2,\"price\":3}" }))).toStartWith("Enter Line memo")
    expect(refusal(() => formInput(spec, { ...answers, line: "{\"qty\":0,\"price\":3,\"memo\":null}" }))).toBe("Enter Line qty between 1 and 9")
    expect(refusal(() => formInput(spec, { ...answers, line: "{\"qty\":1,\"price\":3,\"memo\":null,\"x\":1}" }))).toStartWith("Enter Line with only")
  })

  test("reference fields offer candidates and refuse others", () => {
    const people = [{ id: "u-1", label: "Mona" }, { id: "u-2", label: "Karim" }]
    expect(referenceField("approver", "Approver", people)).toEqual(
      { key: "approver", label: "Approver", kind: "reference", required: true, value: "", options: people })
    const spec = [{ key: "approver", label: "Approver", type: { kind: "text", maxBytes: 64 } as IrType, options: people }]
    expect(formFields(spec)[0]?.kind).toBe("reference")
    expect(formInput(spec, { approver: "u-2" })).toEqual({ approver: "u-2" })
    expect(refusal(() => formInput(spec, { approver: "u-9" }))).toBe("Choose Approver")
    expect(refusal(() => formInput(spec, {}))).toBe("Choose Approver")
  })

  test("enum choices override humanized labels", () => {
    const type: IrType = { kind: "enum", values: ["net_30", "COD"] }
    expect(formField("terms", type, { label: "Terms" }).options).toEqual([{ id: "net_30", label: "Net 30" }, { id: "COD", label: "COD" }])
    expect(formField("terms", type, { label: "Terms", choices: [{ id: "COD", label: "Cash on delivery" }] }).options)
      .toEqual([{ id: "COD", label: "Cash on delivery" }])
  })
})

test("amounts convert with the currency's own scale and never round", () => {
  const amount = (raw: string, currency: string) => formInput([{ key: "a", type: { kind: "int", lo: 1, hi: 10000000000 }, label: "Amount", currency }], { a: raw }).a
  expect([amount("1,250.50", "USD"), amount("١٬٢٥٠٫٥٠", "USD"), amount("1250", "JPY"), amount("1.234", "KWD"), amount("100000000", "USD")])
    .toEqual([125050, 125050, 1250, 1234, 10000000000])
  for (const [raw, currency] of [["1.005", "USD"], ["1.5", "JPY"], ["0", "USD"], ["100000000.01", "USD"], ["1e3", "USD"], ["12,50", "USD"]] as const) expect(() => amount(raw, currency)).toThrow("Enter Amount")
  expect([majorUnits(125050, "USD"), majorUnits("5", "KWD"), majorUnits(1250, "JPY"), majorUnits(1, "")]).toEqual(["1250.50", "0.005", "1250", ""])
})

test("a typed day reads day first and rejects days that do not exist", () => {
  expect(["22/12/2026", "٢٢/١٢/٢٠٢٦", "22 12 2026", "22122026", "2/1/2026", "22 / 12 / 2026", "2026-12-22"].map(readDay))
    .toEqual(["2026-12-22", "2026-12-22", "2026-12-22", "2026-12-22", "2026-01-02", "2026-12-22", "2026-12-22"])
  expect(["12/22/2026", "31/02/2026", "22/12/26", "", "tomorrow"].map(readDay)).toEqual(["", "", "", "", ""])
  expect(["22/12/2026 14:30", "2026-12-22T09:05", "22/12/2026 25:00"].map(readMoment)).toEqual(["2026-12-22T14:30", "2026-12-22T09:05", ""])
})

test("the day field follows the page language when the browser's picker cannot", () => {
  const now = new Date(2026, 0, 1)
  expect(dayEntry("ar", "en-US", now)).toEqual({ picker: false, today: "01/01/2026", yesterday: "31/12/2025" })
  expect([dayEntry("en", "en-GB", now).picker, dayEntry("ar-EG", "ar", now).picker]).toEqual([true, true])
})
