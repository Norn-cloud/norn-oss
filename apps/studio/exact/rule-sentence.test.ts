import { describe, expect, test } from "bun:test"
import { publicTarget } from "../scripts/check-studio-rebuild.ts"
import { checkSentence, roundTrip, wordFormula } from "../test/rule-roundtrip.ts"
import { readyWords } from "./behavior-locale.ts"
import { ruleValue, ruleView } from "./rule-sentence.ts"

await readyWords("ar")

const text = { kind: "text", maxBytes: 64 }
const kind = JSON.stringify({
  types: {
    actor: text, "actor.roles": { kind: "list", maxLen: 9, inner: text }, today: { kind: "date" },
    "order.score": { kind: "int", lo: 0, hi: 99 },
    "order.amount": { kind: "decimal", scale: 2, lo: "0", hi: "9999", currencySource: { property: "currency" } },
    "order.currency": { kind: "currency" }, "order.requester": text,
    "order.status": { kind: "enum", values: ["open", "in_review"] }, "order.due": { kind: "date" },
    "order.paid": { kind: "bool" }, "order.note": { kind: "option", inner: text }, "order.limit": { kind: "option", inner: { kind: "int", lo: 0, hi: 9 } },
  },
  names: { actor: { label: "The person acting", group: "Person", system: true } },
  roles: [{ id: "reviewer", label: "Reviewer" }],
  expected: { kind: "bool" },
})
const view = (value: string, locale = "en") => ruleView(locale, [{ key: "rule", value }], [{ id: "rule", kind }], "").rules[0]!
const words = (value: string) => view(value).lines.map((line) => [...line.join, ...line.words].map((word) => word.text).join(" "))

describe("rule sentences", () => {
  test("cover comparisons, stage, roles, people, amounts, dates and groups", () => {
    const formulas = [
      "order.score < 60", 'order.status != "open"', 'fold(actor.roles, false, (acc,item) => acc || item == "reviewer")',
      "actor == order.requester", "order.amount > 250.00", "order.due < today", "order.paid", "!order.paid", "isSome(order.note)",
      "order.score >= 1 && (order.amount > 250.00 || order.paid) && actor == order.requester",
    ]
    for (const formula of formulas) expect(checkSentence(formula, kind, "").kind).toBe("sentence")
    expect(words("order.score < 60")).toEqual(["score is below 60"])
    expect(view("order.score >= 1 && (order.amount > 250.00 || order.paid)").lines.map((line) => line.depth)).toEqual([0, 0, 1, 1, 1])
  })
  test("show the formula when a sentence cannot say it", () => {
    const computed = checkSentence("order.amount > order.score * 2 + 1.50", kind, "")
    expect(computed.lines[0]!.words.at(-1)!.text).toContain("2")
    for (const formula of ["if(order.paid, order.score > 1, true)"]) {
      const rule = checkSentence(formula, kind, "")
      expect(rule.kind).toBe("formula")
      expect(rule.summary.length).toBeGreaterThan(0)
    }
    expect(checkSentence("(order.score < 60) == (order.score > 10)", kind, "").summary)
      .toBe("“score is below 60” and “score is above 10” are both true or both false")
    expect(view("order.score <").kind).toBe("invalid")
    expect(view("order.score <").error).not.toBe("")
    expect(view("").kind).toBe("start")
  })
  test("read typed values in either digit set and refuse the wrong kind", () => {
    const mark = "order.score < \u0001"
    expect(ruleValue(mark, "int", "٦٥", "ar")).toEqual({ value: "order.score < 65", error: "" })
    expect(ruleValue(mark, "int", "6.5", "en").error).toBe("Enter a whole number.")
    expect(ruleValue(mark, "int", "six", "en").error).toBe("Enter a number.")
    expect(ruleValue("\u0001", "dec:2", "-7.5", "en").value).toBe("neg(7.50)")
    expect(ruleValue("\u0001", "dec:2", "7.555", "en").error).toBe("Use fewer decimal places.")
    expect(ruleValue("\u0001", "text", 'say "yes"', "en").value).toBe('"say \\"yes\\""')
  })
  test("say the same rule in Arabic", () => {
    const rule = view("order.score < 60", "ar")
    expect(rule.kind).toBe("sentence")
    expect(rule.lines[0]!.words.map(wordFormula)).toEqual(view("order.score < 60").lines[0]!.words.map(wordFormula))
    expect(rule.summary).not.toBe(view("order.score < 60").summary)
  })
  test("round-trip every expression in the public rebuild", async () => {
    const target = await publicTarget()
    const { seen, missed, policy } = await roundTrip(target.expected, target.scenarios)
    expect(missed).toEqual([])
    expect(policy).toEqual(["condition\nne(actor, request.requester)"])
    const request = { types: { actor: text, "request.requester": text }, roles: [], expected: { kind: "bool" } }
    for (const key of policy) expect(checkSentence(key.split("\n")[1]!, JSON.stringify(request), "").kind).toBe("sentence")
    expect(seen.size).toBeGreaterThan(9)
  }, 60000)
})
