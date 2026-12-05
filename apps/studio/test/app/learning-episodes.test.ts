import { expect, test } from "bun:test"
import { HtmlScene } from "@effect/ui/html/testing"
import { Locator, Story } from "@effect/ui/testing"
import { Effect } from "effect"

import { LearningCapabilities } from "../../src/app/domain/learning/Capabilities.ts"
import { decodeEpisode } from "../../src/app/domain/learning/Episode.ts"
import { decodeMisfitByLaw } from "../../src/app/domain/learning/Misfit.ts"
import { decoding } from "../../src/app/domain/learning/Read.ts"
import { EpisodesMessage, EpisodesPageNoDeps } from "../../src/app/pages/learning/EpisodesPage.ts"
import { LearningRead } from "../../src/app/queries/Learning.ts"

const scope = { orgId: "org_a", environmentId: "env_a" }
const live = LearningCapabilities.cases.Live.make({ objectTypes: ["learning.Episode"], publishedQuestions: [], lawTitles: {} })

const episode = (overrides: Readonly<Record<string, unknown>> = {}) => ({
  objectType: "learning.Episode",
  id: "ep_1",
  version: "3",
  values: {
    decision: { id: "dec_1", receiptHash: "h1", commitSeq: "4", recordedAtMs: "1700000000000", question: "Refund the order?", risk: "low", options: [{ id: "yes", label: "Refund" }, { id: "no", label: "Keep" }], choice: "no", note: null, decidedBy: "Ops lead" },
    run: { id: "run_1", generation: "1", flow: { ruleId: "shop.refund.flow.rule", version: "1", title: null }, step: { id: "ask", label: null } },
    recommendation: { pick: "yes", rationale: null, producer: { receiptHash: "h2", commitSeq: "3", functionId: "shop.suggest", manifestPin: "pin", lifecycle: "active" } },
    agreement: "overridden",
    context: { definitionGeneration: "1", asOfCommitSeq: "2", subjects: [] },
    ruleOutcomes: [],
    outcome: { state: "open", spec: { title: "Customer kept", within: null }, record: null },
    standing: "context",
    triage: null,
    ...overrides,
  },
})

test("a learning page stays closed until the cell advertises what it reads", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(EpisodesPageNoDeps, { scope })
    s.loaded("capabilities", LearningCapabilities.cases.Live.make({ objectTypes: [], publishedQuestions: [], lawTitles: {} }))
      .expect(Locator.text("Unavailable in this workspace")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("episodes list the cell's page and flag a record that contradicts itself", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(EpisodesPageNoDeps, { scope })
    s.loaded("capabilities", live)
      .loaded("episodes", LearningRead.cases.Served.make({ document: { records: [episode(), episode({ agreement: "accepted" }), { id: "ep_3", withheld: true }], next: "c2" } }))
      .expect(Locator.text("Refund the order?")).toExist()
      .expect(Locator.text("Overridden")).toExist()
      .expect(Locator.text("Malformed episode (/agreement is accepted but the choice is not the suggestion)")).toExist()
      .expect(Locator.text("Withheld by cell policy")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("paging keeps the cursor trail and a moved snapshot starts over", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(EpisodesPageNoDeps, { scope })
    s.loaded("capabilities", live)
    s.loaded("episodes", LearningRead.cases.Served.make({ document: { records: [] } }))
    s.send(EpisodesMessage.ClickedNext({ cursor: "c2" }))
    expect(s.model.cursors).toEqual([null, "c2"])
    expect(s.model.index).toBe(1)
    s.loaded("episodes", LearningRead.cases.Refused.make({ status: 409, code: "object.snapshot_moved", message: "moved", diagnostics: [] }))
    s.loaded("episodes", LearningRead.cases.Served.make({ document: { records: [] } }))
    expect(s.model).toMatchObject({ cursors: [null], index: 0, notice: "Data changed, reloaded." })
  }).pipe(Effect.scoped, Effect.runSync))

test("decoders read exact numbers and refuse contradictions", () => {
  expect(decoding(() => decodeEpisode(episode())).kind).toBe("ok")
  expect(decoding(() => decodeEpisode(episode({ standing: "measured" })))).toEqual({ kind: "malformed", problem: "/standing is measured exactly when the outcome is recorded" })
  const board = decodeMisfitByLaw({
    complete: true, effectiveAsOf: "2026-01-01T00:00:00Z", freshness: "exact", knownAsOf: "9", nowMs: "1700000000000", exclusions: {},
    rows: { a: { bucket: ["law.a", "override"], value: "0.25", totals: ["1", "4"], members: {} }, b: { bucket: ["law.b", "override"], value: "0.5", totals: ["2", "4"], members: {} } },
  })
  expect(board.kind === "ok" ? board.item.rows.map((row) => [row.lawId, row.override?.percent]) : board).toEqual([["law.b", "50.00%"], ["law.a", "25.00%"]])
})
