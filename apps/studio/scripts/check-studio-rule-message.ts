import assert from "node:assert/strict"
import type { Measure } from "../exact/formula.ts"
import { followLimit, messageDrift, renumbered } from "../exact/rule-message.ts"
import type { RuleRow } from "../exact/rule-table.ts"

for (const [text, from, to, wanted] of [
  ["It must be at least EGP 112.", "112.00", "150.00", "It must be at least EGP 150."],
  ["It must be at least EGP 112.00.", "112.00", "150.5", "It must be at least EGP 150.50."],
  ["Over 10,000 needs the owner.", "10000.00", "15000.00", "Over 15,000 needs the owner."],
  ["Over 10000 needs the owner.", "10000", "15000", "Over 15000 needs the owner."],
  ["Over 900 needs the owner.", "900", "1500", "Over 1,500 needs the owner."],
  ["أكثر من ١٠٬٠٠٠ جنيه", "10000", "15000.25", "أكثر من ١٥٬٠٠٠٫٢٥ جنيه"],
  ["أكثر من 10,000 جنيه", "10000", "900", "أكثر من 900 جنيه"],
  ["Form A-112 is needed above 112", "112", "150", "Form A-112 is needed above 150"],
  ["5 papers above 5", "5", "6", "5 papers above 5"],
  ["Above 1120 or 11.2", "112", "150", "Above 1120 or 11.2"],
  ["Ask your lead", "112", "150", "Ask your lead"],
] as const) assert.equal(renumbered(text, from, to), wanted)

const fields: Measure[] = [{ key: "amount", label: "Amount", kind: "money", scale: 2, currency: "EGP" }, { key: "days", label: "Days", kind: "int", scale: 0 }] as Measure[]
const row = (amount: string, english: string, arabic: string, days = ""): RuleRow => ({ key: "least", label: english, arabic, on: "create", person: "", either: false, off: false,
  parts: [{ id: "need0", field: "amount", operator: "lt", value: amount, need: true, other: false }, ...(days ? [{ id: "need1", field: "days", operator: "gt" as const, value: days, need: true, other: false }] : [])] })
let seed = 11, followed = 0
const number = (most: number) => (seed = (seed * 48271) % 2147483647) % most
const shapes = [(value: number) => value.toLocaleString("en-US"), (value: number) => String(value), (value: number) => value.toLocaleString("en-US", { minimumFractionDigits: 2 }), (value: number) => value.toLocaleString("ar-EG")]
for (let turn = 0; turn < 2000; turn++) {
  const old = 1 + number(200_000), next = 1 + number(200_000), shape = shapes[turn % shapes.length]!
  if (old === next) continue
  const before = row(old + ".00", "It must be at least EGP " + shape(old) + ".", "يجب ألا يقل عن " + shape(old) + " جنيه."), after = followLimit(before, { ...before, parts: [{ ...before.parts[0]!, value: next + ".00" }] }, fields)
  assert.deepEqual(messageDrift(before, fields), [])
  assert.deepEqual(messageDrift(after, fields), [], "the message follows the limit: " + after.label)
  assert.notEqual(after.label, before.label)
  assert.equal(messageDrift({ ...after, label: before.label, arabic: before.arabic! }, fields).length, 2, "an old number is noticed")
  const back = followLimit(after, { ...after, parts: before.parts }, fields)
  if (turn % shapes.length !== 1) assert.deepEqual(back, before, "going back restores the message")
  followed++
}
assert.deepEqual(messageDrift(row("150", "At least 150 within 3 days", "", "3"), fields), [])
assert.deepEqual(messageDrift(row("150", "At least 150 within 5 days", "", "3"), fields).map(item => [item.says, item.limit]), [["5", "3"]])
assert.deepEqual(messageDrift(row("150", "Ask your lead", "اسأل المسؤول"), fields), [])
console.log("Rule messages follow their limits: " + followed + " changes, in English and Arabic digits.")
