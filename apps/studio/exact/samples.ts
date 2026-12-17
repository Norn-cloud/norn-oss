export const sampleOrders = [
  { id: "ORD-1045", customer: "Northwind Trading", day: 6, amount: 48200, received: 0 },
  { id: "ORD-1044", customer: "Atlas Mills", day: 5, amount: 31600, received: 31600 },
  { id: "ORD-1043", customer: "Meridian Supply", day: 4, amount: 26400, received: 12000 },
  { id: "ORD-1042", customer: "Cedar Textiles", day: 3, amount: 18200, received: 18200 },
  { id: "ORD-1041", customer: "Indigo House", day: 2, amount: 34800, received: 24000 },
  { id: "ORD-1040", customer: "Delta Works", day: 1, amount: 12900, received: 12900 },
]

export const examples = [
  {
    label: "Time entries", file: "timesheets.csv", target: "TimeEntry",
    columns: ["entry_id", "person", "hours", "project", "milestone_id"],
    outputs: ["id", "worker", "duration", "milestone"],
    rows: [
      ["T-104", "Mina", "6.5", "Atlas", "MS-21"],
      ["T-105", "Salma", "4", "Atlas", "MS-22"],
      ["T-106", "Nadia", "8", "Orion", "MS-30"],
    ],
    explanation: "Two entries share the project Atlas but belong to different milestones.",
    prefix: "MS",
  },
  {
    label: "Expenses", file: "expenses.csv", target: "Expense",
    columns: ["expense_id", "team", "amount", "vendor", "invoice_id"],
    outputs: ["id", "department", "total", "invoice"],
    rows: [
      ["E-441", "Design", "450", "Print House", "INV-44"],
      ["E-442", "Design", "600", "Print House", "INV-45"],
      ["E-443", "Sales", "275", "Parcel Co", "INV-46"],
    ],
    explanation: "Two purchases from Print House refer to different invoices.",
    prefix: "INV",
  },
] as const
type Entry = { input: string; output: string; valid: boolean }
export function sample(value: string, index: number, prefix: string): Entry {
  const clean = value.trim()
  const numeric = index === 2
  const valid = value.length <= 256 && (numeric ? /^\d+(\.\d+)?$/.test(clean) && Number.isFinite(Number(clean))
    : index === 3 ? clean.startsWith(prefix + "-") && /^\d+$/.test(clean.slice(prefix.length + 1)) : clean.length > 0
  )
  return { input: value, output: index === 0 ? value : clean, valid }
}

export function checkSheet(label: unknown, inputs: unknown, draft: unknown) {
  const item = examples.find(e => e.label === label)
  if (!item || !Array.isArray(inputs) || inputs.length !== item.outputs.length ||
      !inputs.every(n => Number.isInteger(n) && n >= 0 && n < item.columns.length) ||
      !Array.isArray(draft) || (draft.length && draft.length !== item.rows.length * item.columns.length) ||
      !draft.every(s => typeof s === "string")) throw Error("Invalid sample mapping")
  const values: string[] = draft.length ? draft : item.rows.flat()
  const fields = item.outputs.map((to, i) => {
    const source = inputs[i] as number
    const cells = item.rows.map((row, j) => ({
      id: row[0], ...sample(values[j * item.columns.length + source]!, i, item.prefix),
    }))
    return { id: to, index: i, from: item.columns[source]!, to, cells,
      op: ["copy", "trim", "number", "trim"][i]!, held: cells.filter(c => !c.valid).length }
  })
  return { id: item.label, file: item.file, target: item.target, explanation: item.explanation, values, fields, failed: fields.filter(f => f.held > 0).length,
    columns: item.columns.map((name, index) => ({ id: name, index })),
    rows: item.rows.map((row, j) => ({ id: row[0], cells: item.columns.map((key, i) => {
      const index = j * item.columns.length + i
      return { id: key, index, value: values[index]! }
    }) })) }
}
