import { expect } from "bun:test"
import type { Expression } from "../exact/expression.ts"
import { ruleTree, ruleValue, ruleView, type RuleScope } from "../exact/rule-sentence.ts"
import type { StudioPanel } from "../exact/studio-view.ts"
import { inventory, type Artifact, type Scenario } from "../scripts/rebuild/describe.ts"
import { declarationControls } from "../scripts/rebuild/action-controls.ts"
import { drive } from "../scripts/rebuild/controls.ts"
import { ruleHarness } from "./rule-harness.ts"

const bare = (tree: Expression): unknown => JSON.parse(JSON.stringify(tree, ["op", "args"]))

type Word = ReturnType<typeof ruleView>["rules"][number]["lines"][number]["words"][number]
export const wordFormula = (word: Word) =>
  word.choices.find((choice) => choice.id === word.value)?.next ?? ruleValue(word.template, word.literal, word.typed, "en").value

export function checkSentence(formula: string, kind: string, target: string) {
  const meta = JSON.parse(kind) as RuleScope
  const tree = ruleTree(formula, meta, target)
  for (const locale of ["en", "ar"]) {
    const rule = ruleView(locale, [{ key: "rule", value: formula }], [{ id: "rule", kind }], target).rules[0]!
    expect(rule.error).toBe("")
    expect(rule.summary).not.toBe("")
    expect(["sentence", "value", "formula"]).toContain(rule.kind)
    if (rule.kind === "formula") expect(rule.lines).toEqual([])
    for (const line of rule.lines) for (const word of [...line.join, ...line.words]) {
      if (!word.label) continue
      expect(bare(ruleTree(wordFormula(word), meta, target))).toEqual(bare(tree))
      for (const choice of word.choices) expect(() => ruleTree(choice.next, meta, target)).not.toThrow()
      if (word.literal && word.typed) {
        const again = ruleValue(word.template, word.literal, word.typed, locale)
        expect(again.error).toBe("")
        expect(bare(ruleTree(again.value, meta, target))).toEqual(bare(tree))
      }
    }
  }
  return ruleView("en", [{ key: "rule", value: formula }], [{ id: "rule", kind }], target).rules[0]!
}

export async function roundTrip(expected: Artifact[], scenarios: Scenario[]) {
  const { brief } = inventory(expected, scenarios)
  declarationControls(brief, expected)
  const studio = ruleHarness()
  const seen = new Map<string, string>()
  try {
    await drive({
      view: async (app, section, item) => structuredClone(studio.view(section, item, app)),
      submit: async (panel: StudioPanel, command, changes) => {
        for (const field of panel.fields) {
          const kind = panel.terms.find((term) => term.id === field.key)?.kind
          const value = changes[field.key]
          if (!field.multiline || !kind || !value?.trim()) continue
          seen.set(field.key + "\n" + value, checkSentence(value, kind, changes.target ?? "").kind)
        }
        try {
          const result = await studio.run(panel.section, panel.item, command, changes, panel.app)
          return { ok: true, message: "", item: "", section: "", app: "", ...result } as never
        } catch (error) {
          return { ok: false, message: error instanceof Error ? error.message : String(error) } as never
        }
      },
    }, brief, true)
  } finally {
    studio.close()
  }
  const reached = brief.filter((row) => row.kind !== "scenario")
  const formulas = (rows: typeof brief) => [...new Set(rows.flatMap((row) => row.edits ?? []).flatMap(({ values }) =>
    Object.entries(values).filter(([key]) => ["condition", "expression", "when", "value", "amount", "linkValue"].includes(key) || key.includes("."))
      .filter(([, value]) => value.trim()).map(([key, value]) => key + "\n" + value)))]
  const missed = (rows: typeof brief) => formulas(rows).filter((key) => !seen.has(key))
  return { seen, missed: missed(reached.filter((row) => !row.requiresPolicy)), policy: missed(reached.filter((row) => row.requiresPolicy)) }
}
