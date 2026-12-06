import { test } from "bun:test"
import { HtmlScene } from "@effect/ui/html/testing"
import { Locator } from "@effect/ui/testing"
import { Effect } from "effect"

import { LearningCapabilities } from "../../src/app/domain/learning/Capabilities.ts"
import { CasesPageNoDeps } from "../../src/app/pages/learning/CasesPage.ts"
import { MisfitPageNoDeps } from "../../src/app/pages/learning/MisfitPage.ts"
import { ProposalPageNoDeps } from "../../src/app/pages/learning/ProposalPage.ts"
import { ProposalsPageNoDeps } from "../../src/app/pages/learning/ProposalsPage.ts"
import { EpisodePageNoDeps } from "../../src/app/pages/learning/EpisodePage.ts"
import { LearningRead } from "../../src/app/queries/Learning.ts"

const scope = { orgId: "o", environmentId: "e" }
const caps = LearningCapabilities.cases.Live.make({ objectTypes: ["learning.Episode", "learning.CuratedCase", "learning.EvalSet", "learning.GapProposal"], publishedQuestions: ["learning.misfit_by_law", "learning.triage_over_time"], lawTitles: { "law.a": "Refunds stay small" } })
const served = (document: unknown) => LearningRead.cases.Served.make({ document })
const proposal = { objectType: "learning.GapProposal", id: "p1", version: "1", offers: ["learning.submit_gap_proposal"], values: { title: "Tighten", summary: "s", status: "refused", target: { artifactId: "law.a", kind: "law", label: null }, diff: { summary: "d", before: "a", after: "b", patch: "-a+b" }, episodeIds: ["ep1"], author: "A", createdAtMs: "1", updatedAtMs: "2", checker: { status: "refused", diagnostics: [{ code: "x", message: "bad" }] }, replay: { evalSetId: "s", evalSetName: "Holdout", evalSetVersion: "1", definitionPin: "pin", replayedAtMs: "3", totalCases: "1", flippedCount: "1", protectedFlippedCount: "1", admissionStatus: "refused", refusalReason: null, cases: [{ caseId: "c1", episodeId: "ep1", label: "Case one", protected: true, supersededByRuling: false, beforeOutcome: "allowed", afterOutcome: "refused", flipped: true, detail: null }] }, ruling: null, supersedesProposalId: null } }
const caseRec = { objectType: "learning.CuratedCase", id: "c1", version: "1", values: { episodeId: "ep1", decisionReceipt: { receiptHash: "h", commitSeq: "1" }, outcomeReceipt: { receiptHash: "h2", commitSeq: "2" }, question: "Refund?", expectedChoice: "no", agreement: "accepted", protected: true, note: null, curatedBy: "B", curatedAtMs: "5", evalSetIds: [] } }
const setRec = { objectType: "learning.EvalSet", id: "s1", version: "1", values: { name: "Holdout", splitKey: "k", setVersion: "1", status: "unsealed", sealedAtMs: null, sealedBy: null, parentSetId: null, caseRefs: [], createdBy: "C", createdAtMs: "6" } }

test("each learning page reads its documents from the cell and offers only the cell's actions", () =>
  Effect.gen(function* () {
    const p = yield* HtmlScene.make(ProposalPageNoDeps, { scope, id: "p1" })
    p.loaded("capabilities", caps).loaded("proposal", served(proposal)).loaded("actions", [{ actionId: "learning.submit_gap_proposal", title: "Submit", objectKind: "learning.GapProposal", objectIdField: "id" }])
      .expect(Locator.text("Admission refused by replay")).toExist()
      .expect(Locator.text("Submit")).toExist()
    const l = yield* HtmlScene.make(ProposalsPageNoDeps, { scope })
    l.loaded("capabilities", caps).loaded("proposals", served({ records: [proposal] })).loaded("creates", [])
      .expect(Locator.text("Tighten")).toExist()
    const c = yield* HtmlScene.make(CasesPageNoDeps, { scope })
    c.loaded("capabilities", caps).loaded("cases", served({ records: [caseRec] })).loaded("sets", served({ records: [setRec] })).loaded("caseCreates", []).loaded("setCreates", []).loaded("setActions", [])
      .expect(Locator.text("Refund?")).toExist()
    const m = yield* HtmlScene.make(MisfitPageNoDeps, { scope })
    m.loaded("capabilities", caps)
      .loaded("misfit", served({ complete: true, effectiveAsOf: "x", freshness: "exact", knownAsOf: "9", nowMs: "1700000000000", exclusions: {}, rows: { a: { bucket: ["law.a", "override"], value: "0.25", totals: ["1", "4"], members: {} } } }))
      .loaded("triage", served({ complete: true, effectiveAsOf: "x", freshness: "exact", knownAsOf: "9", nowMs: "1700000000000", exclusions: {}, rows: { a: { bucket: ["2026-01-05", "gap"], value: "2", totals: [], members: {} } } }))
      .loaded("drafts", [{ actionId: "learning.draft_gap_proposal", title: "Draft proposal" }])
      .expect(Locator.text("Refunds stay small")).toExist()
      .expect(Locator.text("Draft proposal")).toExist()
    const e = yield* HtmlScene.make(EpisodePageNoDeps, { scope, id: "ep1" })
    e.loaded("capabilities", caps).loaded("episode", LearningRead.cases.Refused.make({ status: 404, code: "object.not_found", message: "Gone", diagnostics: [] }))
      .expect(Locator.text("No such episode")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))
