import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { BI, DL, LB } from "../src/builder/index.ts"
import { G } from "../src/index.ts"
import { compileModule } from "../src/native-compiler.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { checker } from "./checker.ts"

const file = join(TOOL_ROOT, "fixtures/definitions/labels.source.ts")
const scope = { orgId: "org_demo", environmentId: "dev" }
const LABEL_MEMBER = /^\s*(label|localizedDescription|needsReview|propertyLabels|valueLabels): .*\n/gm
const compile = (source: string): any[] => {
  const result = compileModule(source, scope)
  if (!result.ok) throw new Error(JSON.stringify(result.diagnostics))
  return result.artifacts as any[]
}

test("labels lower to their own artifact and leave every definition artifact byte-identical", () => {
  const source = readFileSync(file, "utf8")
  const labelled = compile(source)
  const plain = compile(source.replace(LABEL_MEMBER, ""))
  expect(plain.some(a => a.kind === "labels")).toBe(false)
  expect(labelled.filter(a => a.kind !== "labels")).toEqual(plain)
  const invoice = labelled.find(a => a.artifactId === "sales.Invoice.entity.labels")
  expect(invoice.kind).toBe("labels")
  expect(invoice.payload.labelsVersion).toBe("0.1")
  expect(invoice.payload.entries).toContainEqual({ target: { kind: "objectType", objectType: "sales.Invoice" }, label: { ar: "فاتورة", "ar-EG": "فاتورة بيع", en: "Invoice" }, description: { ar: "فاتورة بيع صادرة لعميل.", en: "A sales invoice issued to a customer." }, review: { "ar-EG": "needs_review" } })
  expect(invoice.payload.entries).toContainEqual({ target: { kind: "enumValue", objectType: "sales.Invoice", property: "status", value: "posted" }, label: { ar: "مُرحّلة", en: "Posted" } })
  expect(labelled.find(a => a.artifactId === "sales.Party.interface.labels").payload.entries).toContainEqual({ target: { kind: "property", objectType: "sales.Party", property: "id" }, label: { ar: "الكود", en: "Code" } })
}, 30_000)

test("typed LEXICON-1, BI/forecast/scenario, goals/optimize, and norn.datalog.v1 builders lower cleanly", () => {
  const lex = LB.lowerCatalog(LB.lexicon({ id: "sales.lexicon", title: "Sales Lexicon", version: "0.1.0", glossary: [{ term: "Norn", mode: { kind: "do_not_translate" } }], uiStrings: [{ namespace: "sales", contentHash: "abc", label: { en: "{n} bills" }, aliases: { en: ["Invoice"] }, plural: { en: { one: "{n} bill", other: "{n} bills" } } }] }), { scope, sourcePath: "sales.ts" })
  expect((lex.artifact as any).payload.glossary[0].term === "Norn" && (lex.artifact as any).payload.entries[0].plural.en.one === "{n} bill").toBe(true)
  const harmKpi = BI.kpi({ id: "kpi.harm", title: "ER Harm", questionId: "q.harm", metricExpr: "er.harm", unitCode: "1", grain: "day" })
  const biSpec = BI.lowerBiSpec({ kpis: [harmKpi], forecasts: [BI.forecast({ id: "f.harm", targetKpiId: "kpi.harm", horizonSteps: 14, grain: "day", quantiles: [0.1, 0.5, 0.9] })], scenarios: [BI.scenario({ id: "s.1", title: "Staffing", goalProgramId: "gp.moh", levers: [{ variableExpr: "er.nurses", unitCode: "1", minValue: 5, maxValue: 50, baselineValue: 20 }], trackedKpiIds: ["kpi.harm"] })] }) as any
  const safety = { id: "c.1", goalId: "g.safe", scopeOwner: "moh", metricExpr: "er.harm", predicateExpr: "er.harm <= 0", upperBound: 0, unitCode: "1", priorityTier: "safety_harm_floor", sourceArtifactId: "law.safe" } as const
  const objective = { id: "o.1", goalId: "g.safe", scopeOwner: "moh", direction: "minimize", targetValue: 0, priorityTier: "safety_harm_floor" } as const
  const edge = { id: "edge", sourceGoalId: "g.local", targetGoalId: "g.safe", effect: "hurts" } as const
  const program = G.goalProgram({ goals: [G.goal({ id: "g.safe", title: "Safety", scopeOwner: "moh", priorityTier: "safety_harm_floor" }), G.goal({ id: "g.local", title: "Local", scopeOwner: "er", priorityTier: "operational_target" })], objectives: [BI.kpiToObjective(harmKpi, objective)], constraints: [G.constraint({ ...safety, nonCompensatory: true })], contributions: [G.contribution(edge)] })
  const gp = G.lowerGoalProgram(program)
  expect(gp).toEqual({ goalTiers: { "g.safe": "safety_harm_floor", "g.local": "operational_target" }, objectives: [{ ...objective, metricExpr: "er.harm", unitCode: "1", weight: 1 }], constraints: [{ ...safety, nonCompensatory: true }], contributions: [edge] })
  const recs = G.lowerGoalProgramToRecords(program)
  expect(recs.map(([kind]) => kind)).toEqual(["goals.Goal", "goals.Goal", "goals.Objective", "goals.Constraint", "goals.Contribution"])
  expect(recs[3]![1]).toMatchObject({ id: "c.1", goal: "g.safe", scope_owner: "moh", metric_expr: "er.harm", upper_bound: 0, source_artifact_id: "law.safe" })
  // @ts-expect-error Exercise the runtime check for untyped callers.
  expect(() => G.constraint({ ...safety, nonCompensatory: false })).toThrow("must be nonCompensatory: true")
  const dl = DL.lowerDatalogProgram(DL.coiHierarchyAndCycleProgram()) as any
  expect(biSpec.forecasts[0].horizonSteps === 14 && dl.version === "norn.datalog.v1" && dl.rules.some((r: any) => r.id === "coi_cycle_rule")).toBe(true)
})

test("a label for an undeclared property is refused at compile time", () => {
  const result = compileModule(readFileSync(file, "utf8").replace('propertyLabels: { id: { en: "Invoice number"', 'propertyLabels: { total: { en: "Total" }, id: { en: "Invoice number"'), scope)
  expect(result.ok).toBe(false)
}, 30_000)

test.skipIf(!checker)("Rust admits the labelled set and refuses a label on an unknown value", () => {
  const artifacts = compile(readFileSync(file, "utf8"))
  expect(checker!.checkArtifactSet(artifacts).diagnostics.diagnostics).toEqual([])
  expect(checker!.checkArtifactSet(artifacts).admitted).toBe(true)
  const unknown = compile(readFileSync(file, "utf8").replace("posted: { en: \"Posted\"", "void: { en: \"Void\""))
  const codes = (checker!.checkArtifactSet(unknown).diagnostics.diagnostics as unknown as readonly { code: string }[]).map(d => d.code)
  expect(codes).toContain("labels.admission.unknown_target")
}, 30_000)

test("a standalone Norn.labels catalog overlays another layer's types and needs no definition of its own", () => {
  const source = `import { Norn } from "@norn/authoring"
export const Arabic = Norn.labels({
  id: "locale.ar_eg.labels", title: "Arabic", version: "0.1.0", requiredLocales: ["ar"], needsReview: ["ar"],
  types: { "sales.Invoice": { label: { ar: "فاتورة" }, properties: { status: { ar: "الحالة" } }, values: { status: { posted: { ar: "مُرحّلة" } } } } },
  actions: { "sales.post": { label: { ar: "ترحيل الفاتورة" }, needsReview: [] } },
})
`
  const [catalog] = compile(source)
  expect([catalog.kind, catalog.artifactId, catalog.payload.requiredLocales]).toEqual(["labels", "locale.ar_eg.labels", ["ar"]])
  expect(catalog.payload.entries).toEqual([
    { target: { kind: "objectType", objectType: "sales.Invoice" }, label: { ar: "فاتورة" }, review: { ar: "needs_review" } },
    { target: { kind: "property", objectType: "sales.Invoice", property: "status" }, label: { ar: "الحالة" }, review: { ar: "needs_review" } },
    { target: { kind: "enumValue", objectType: "sales.Invoice", property: "status", value: "posted" }, label: { ar: "مُرحّلة" }, review: { ar: "needs_review" } },
    { target: { kind: "action", actionId: "sales.post" }, label: { ar: "ترحيل الفاتورة" } },
  ])
}, 30_000)

test("a description without a label is a compile error, and label text is lowered in NFC", () => {
  const source = readFileSync(file, "utf8")
  const orphan = compileModule(source.replace('  label: { en: "Party", ar: "طرف" },\n', '  localizedDescription: { en: "A party" },\n'), scope)
  expect(orphan.ok).toBe(false)
  expect(JSON.stringify(orphan)).toContain("localizedDescription needs a label")
  // "e" + U+0301 and dal + shadda + fatha are not NFC; the artifact carries the normalized text.
  const loose = compile(source.replace('label: { en: "Party", ar: "طرف" }', 'label: { en: "Cafe\\u0301", ar: "\\u062f\\u0651\\u064e" }'))
  const party = loose.find(a => a.artifactId === "sales.Party.interface.labels").payload.entries[0]
  expect(party.label).toEqual({ en: "Caf\u00e9", ar: "\u062f\u064e\u0651" })
  expect(party.label.en.normalize("NFC")).toBe(party.label.en)
}, 30_000)

test.skipIf(!checker)("Rust admits the compiled goals pack with its laws and actions", () => {
  const artifacts = compile(readFileSync(join(TOOL_ROOT, "../../registry/packs/goals/goals.ts"), "utf8"))
  expect(artifacts.map(a => a.artifactId)).toEqual(expect.arrayContaining([
    "goals.Goal.entity", "goals.Objective.entity", "goals.Constraint.entity", "goals.Contribution.entity",
    "goals.Constraint.safety_non_compensatory.law", "goals.Objective.non_negative_weight.law", "goals.Objective.valid_bounds.law",
    "goals.goal.register.action", "goals.constraint.register.action", "goals.objective.register.action",
  ]))
  const checked = checker!.checkArtifactSet(artifacts)
  expect(checked.diagnostics.diagnostics).toEqual([])
  expect(checked.admitted).toBe(true)
}, 30_000)

test.skipIf(!checker)("object, law and rule labels cover both required locales", () => {
  const fixtures = join(TOOL_ROOT, "fixtures/object")
  const artifacts = ["concise.ts", "catalog.ts"].flatMap(name => compile(readFileSync(join(fixtures, name), "utf8")))
  const valueTypes = JSON.parse(readFileSync(join(TOOL_ROOT, "../../registry/core/artifacts/core.value_types.entity.json"), "utf8"))
  const result = checker!.checkArtifactSet(artifacts, { base: [valueTypes] })
  expect(result.diagnostics.diagnostics).toEqual([])
  expect(result.admitted).toBe(true)
}, 30_000)
