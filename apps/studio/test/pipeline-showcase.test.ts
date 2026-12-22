import { expect, test } from "bun:test"
import { pipelineShowcase } from "../exact/pipeline-showcase.ts"

const keys = (value: object) => Object.keys(value).sort()
const viewKeys = ["caption","edges","gridX","gridY","height","inspector","nextStepId","pagerLabel","pipelineId","pipelines","scenarioId","scenarios","stepId","steps","subtitle","title","verdict","width"]
const stepKeys = ["ariaLabel","detail","height","icon","id","index","kind","latency","selected","status","statusLabel","title","tone","width","x","y"]
const edgeKeys = ["active","arrow","d","endX","endY","id","label","labelWidth","labelX","labelY","startX","startY","tone"]
const inspectorKeys = ["explanation","input","meta","note","output","rule","status","statusLabel","stepId","title","tone","violations"]
const choiceKeys = ["id","label","selected"]
const icons = ["symbol:layers","symbol:document","symbol:filter","symbol:lock","symbol:checkmark","symbol:alert","symbol:timer","symbol:mail","symbol:search"]

const expected: Record<string, Record<string, { statuses: string, verdict: string, tone: string, branches: string }>> = {
  "gold-clearing": {
    valid: { statuses: "PPPPPS", verdict: "Admitted · 0.000 g drift", tone: "emerald", branches: "Pass" },
    drift: { statuses: "PPPRSQ", verdict: "Refused · Conservation violation (+0.420 g)", tone: "rose", branches: "Drift" },
    override: { statuses: "PPRSSR", verdict: "Refused · Unauthorized role override", tone: "rose", branches: "Drift" },
  },
  "pdf-invoice-pipeline": {
    matched: { statuses: "PPPPPS", verdict: "Admitted · 5/6 fields pinned", tone: "emerald", branches: "Admit" },
    quarantine: { statuses: "PPQSSQ", verdict: "Quarantined · Held before ontology commit", tone: "amber", branches: "Hold" },
    "unmarked-export": { statuses: "PPPRSR", verdict: "Refused · Marked field leak prevented", tone: "rose", branches: "Hold" },
  },
  "credit-reconciliation": {
    balanced: { statuses: "PPPPPS", verdict: "Admitted · 0.00 NGN variance", tone: "emerald", branches: "Pass" },
    variance: { statuses: "PPPQPP", verdict: "Admitted via Review · Variance receipt pinned", tone: "indigo", branches: "Pass+Review" },
    "self-review": { statuses: "PPPQSR", verdict: "Refused · Dual-control violation", tone: "rose", branches: "Review" },
  },
}
const combinations = Object.entries(expected).flatMap(([pipeline, scenarios]) =>
  Object.entries(scenarios).map(([scenario, want]) => ({ pipeline, scenario, want })))
const tones: Record<string, string> = { passed: "emerald", refused: "rose", quarantined: "amber", skipped: "neutral" }
const links = [[0, 1], [0, 2], [1, 3], [2, 3], [3, 4], [3, 5]]

test("every pipeline and scenario yields the exact view shape and verdict", () => {
  expect(combinations).toHaveLength(9)
  for (const { pipeline, scenario, want } of combinations) {
    const view = pipelineShowcase(pipeline, scenario, "")
    expect(JSON.parse(JSON.stringify(view))).toEqual(view)
    expect(keys(view)).toEqual(viewKeys)
    expect(keys(view.inspector)).toEqual(inspectorKeys)
    expect(keys(view.verdict)).toEqual(["label","tone"])
    for (const step of view.steps) expect(keys(step)).toEqual(stepKeys)
    for (const edge of view.edges) expect(keys(edge)).toEqual(edgeKeys)
    for (const choice of [...view.pipelines, ...view.scenarios]) expect(keys(choice)).toEqual(choiceKeys)
    expect([view.pipelineId, view.scenarioId]).toEqual([pipeline, scenario])
    expect(view.verdict).toEqual({ label: want.verdict, tone: want.tone })
    expect(view.steps.map(step => step.status[0]!.toUpperCase()).join("")).toBe(want.statuses)
    expect(view.pipelines.filter(choice => choice.selected).map(choice => choice.id)).toEqual([pipeline])
    expect(view.scenarios.filter(choice => choice.selected).map(choice => choice.id)).toEqual([scenario])
    expect(view.scenarios).toHaveLength(3)
    expect(view.steps.every(step => step.tone === tones[step.status])).toBe(true)
    expect(view.steps.every(step => icons.includes(step.icon))).toBe(true)
  }
})

test("the branching DAG fans out, merges at the gate and fits the canvas without overlap", () => {
  for (const { pipeline, scenario } of combinations) {
    const view = pipelineShowcase(pipeline, scenario, "")
    const s = view.steps
    expect([view.width, view.height]).toEqual([588, 274])
    expect(s.map(step => step.index)).toEqual([1, 2, 3, 4, 5, 6])
    expect(s.map(step => [step.width, step.height])).toEqual(Array(6).fill([114, 78]))
    expect(s.map(step => [step.x, step.y])).toEqual([[7, 98], [149, 22], [149, 174], [291, 98], [467, 22], [467, 174]])
    for (const a of s) for (const b of s) if (a !== b)
      expect(a.x + a.width <= b.x || b.x + b.width <= a.x || a.y + a.height <= b.y || b.y + b.height <= a.y).toBe(true)
    for (const step of s) {
      expect(Math.min(step.x, step.y)).toBeGreaterThanOrEqual(6)
      expect(step.x + step.width).toBeLessThanOrEqual(view.width - 6)
      expect(step.y + step.height).toBeLessThanOrEqual(view.height - 6)
    }
    expect(view.gridX).toEqual(Array.from({ length: 24 }, (_, i) => 12 + i * 24))
    expect(view.gridY).toEqual(Array.from({ length: 11 }, (_, i) => 12 + i * 24))
    expect(view.edges.map(edge => edge.id).sort()).toEqual(links.map(([from, to]) => `${s[from]!.id}/${s[to]!.id}`).sort())
    expect(view.edges.map(edge => edge.active)).toEqual([...view.edges.map(edge => edge.active)].sort((a, b) => Number(a) - Number(b)))
    for (const edge of view.edges) {
      const [from, to] = edge.id.split("/").map(id => s.find(step => step.id === id)!)
      const [x1, y1, x2, y2] = [from!.x + from!.width, from!.y + from!.height / 2, to!.x, to!.y + to!.height / 2]
      expect([edge.startX, edge.startY, edge.endX, edge.endY]).toEqual([x1, y1, x2, y2])
      const mx = Math.round((x1 + x2) / 2)
      expect(edge.d).toBe(`M${x1} ${y1} C${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`)
      expect(edge.arrow).toBe(`M${x2 - 4} ${y2} l-6 -3.5 v7 z`)
      expect(edge.active).toBe(to!.status !== "skipped")
      expect(edge.tone).toBe(edge.active ? to!.tone : "neutral")
      expect(edge.label === "").toBe(from!.index !== 4)
      if (edge.label === "") continue
      expect([edge.labelX, edge.labelX + edge.labelWidth]).toEqual([x1 + 3, x2 - 3])
      expect(edge.label.length).toBeLessThanOrEqual(6)
      expect(edge.labelWidth).toBeGreaterThanOrEqual(56)
      expect(Math.abs(edge.labelY + 9.5 - (y1 + y2) / 2)).toBeLessThanOrEqual(0.5)
    }
  }
})

test("node captions stay short enough to render without truncation", () => {
  for (const { pipeline, scenario } of combinations) {
    for (const step of pipelineShowcase(pipeline, scenario, "").steps) {
      expect(step.title.length).toBeLessThanOrEqual(15)
      expect(step.title.split(" ").every(word => word.length <= 10)).toBe(true)
      expect(step.detail.length).toBeLessThanOrEqual(11)
      expect(step.latency).toMatch(/^(\d{1,2}ms|—)$/)
    }
  }
})

test("the gate routes each run down the expected branch and skips the untaken one", () => {
  for (const { pipeline, scenario, want } of combinations) {
    const view = pipelineShowcase(pipeline, scenario, "")
    const taken = view.edges.filter(edge => edge.label !== "" && edge.active).map(edge => edge.label).sort()
    expect(taken.join("+")).toBe(want.branches)
    view.steps.forEach((step, i) => {
      if (step.status !== "skipped") return
      expect(step.latency).toBe("—")
      const inspected = pipelineShowcase(pipeline, scenario, step.id).inspector
      expect(inspected.statusLabel).toBe("Skipped")
      expect(inspected.output).toContain("not evaluated")
      if (i === 5) expect(inspected.explanation).toContain("branch was not taken")
    })
    const refused = view.steps.findIndex(step => step.status === "refused")
    if (refused >= 0 && refused < 4) expect(view.steps[4]!.status).toBe("skipped")
    if (view.steps[4]!.status === "skipped") expect(view.steps[4]!.detail).toBe("Blocked")
  }
  expect(pipelineShowcase("gold-clearing", "drift", "").inspector).toMatchObject({ stepId: "law-gate", status: "refused", violations: 1, note: "+0.420 g drift · conservation violated", rule: "assert(abs(in_fine_g - out_fine_g) == 0.000)" })
  expect(pipelineShowcase("gold-clearing", "drift", "hold-audit").inspector).toMatchObject({ status: "quarantined", note: "Lot frozen for assay review" })
  expect(pipelineShowcase("gold-clearing", "override", "").inspector).toMatchObject({ stepId: "custody-role", note: "Cashier lacks override & custody grant", violations: 2 })
  expect(pipelineShowcase("pdf-invoice-pipeline", "quarantine", "").inspector).toMatchObject({ stepId: "sha-dedup", status: "quarantined", note: "Column drift on tax_code_v2" })
  expect(pipelineShowcase("pdf-invoice-pipeline", "unmarked-export", "").inspector.output).toContain("account_last4")
  expect(pipelineShowcase("credit-reconciliation", "variance", "dual-review").inspector).toMatchObject({ status: "passed", violations: 0, note: "Independent reviewer accepted" })
  expect(pipelineShowcase("credit-reconciliation", "self-review", "").inspector).toMatchObject({ stepId: "dual-review", status: "refused", note: "Proposer cannot approve own check" })
})

test("the pager cycles through all six nodes and wraps", () => {
  for (const { pipeline, scenario } of combinations) {
    const ids = pipelineShowcase(pipeline, scenario, "").steps.map(step => step.id)
    let current = ids[0]!
    const seen: string[] = []
    for (let i = 0; i < 6; i++) {
      const view = pipelineShowcase(pipeline, scenario, current)
      expect(view.stepId).toBe(current)
      expect(view.pagerLabel).toBe(`Step ${i + 1}/6 →`)
      expect(view.inspector.meta).toBe(`Step ${i + 1} · ${view.steps[i]!.kind}`)
      expect(view.steps.filter(step => step.selected).map(step => step.id)).toEqual([current])
      for (const text of [view.inspector.note, view.inspector.explanation, view.inspector.input, view.inspector.rule, view.inspector.output]) expect(text).not.toBe("")
      seen.push(current)
      current = view.nextStepId
    }
    expect(seen).toEqual(ids)
    expect(current).toBe(ids[0]!)
  }
})

test("empty or unknown inputs fall back to a valid default view", () => {
  const view = pipelineShowcase("", "", "")
  expect([view.pipelineId, view.scenarioId, view.stepId, view.pagerLabel]).toEqual(["gold-clearing", "valid", "law-gate", "Step 4/6 →"])
  expect(view.title).toBe("Gold Trade-In Clearing")
  expect(pipelineShowcase("nope", "nope", "nope")).toEqual(view)
  expect(pipelineShowcase("credit-reconciliation", "valid", "pos-trade-in")).toEqual(pipelineShowcase("credit-reconciliation", "", ""))
  expect(pipelineShowcase("pdf-invoice-pipeline", "unmarked-export", "").stepId).toBe("marking-gate")
})
