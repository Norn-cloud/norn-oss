import { expect, test } from "bun:test"
import { HtmlLocator, HtmlScene } from "@effect/ui/html/testing"
import { Locator, Story } from "@effect/ui/testing"
import { Effect } from "effect"

import { ImportTriage, effectiveRowStatus, mediaSourceOf, partitionRows, resolutionsOf, type CandidateRow, type TriageBatch } from "../../src/app/domain/ImportTriage.ts"
import { Workspace } from "../../src/app/domain/Workspace.ts"
import { triageActionScreen, TriageActionMessage, TriageActionState } from "../../src/app/features/imports/TriageAction.ts"
import { ImportsMessage } from "../../src/app/features/imports/TriageState.ts"
import { ImportsPageNoDeps } from "../../src/app/pages/imports/ImportsPage.ts"
import { NornCall } from "../../../../packages/norn-ui/src/index.ts"

const scope = { orgId: "org_a", environmentId: "env_a" }
const digest = (digit: string) => `sha256:${digit.repeat(64)}`

const row = (id: string, overrides: Partial<CandidateRow> = {}): CandidateRow => ({
  id,
  artifactId: "art-1",
  targetObjectType: "demo.Entry",
  windowLabel: "W47",
  entityAliasId: null,
  entityRecordId: "ent-1",
  entityLabel: "Unit Alpha",
  status: "imported_unverified",
  effectiveAt: "2026-11-16",
  observedAt: "2026-11-16T09:15:00Z",
  recordedAt: null,
  fields: [{ id: "f-qty", name: "quantity", label: "Quantity", extractedValue: "12", value: "12", confidenceBps: 6000, box: { x: "0.1", y: "0.1", w: "0.2", h: "0.05" }, findingIds: [] }],
  findings: [],
  ambiguities: [],
  receipt: null,
  ...overrides,
})

const batch: TriageBatch = {
  batchId: "batch-1",
  title: "Window W47",
  targetObjectType: "demo.Entry",
  lowConfidenceThresholdBps: 9000,
  actions: { bindAlias: "demo.alias.bind", createEntity: "demo.entity.create", ignoreAlias: "demo.alias.ignore", promoteRow: "demo.import.promote", resolveSupersession: "demo.import.resolve" },
  aliases: [{
    id: "alias-1",
    externalHandle: "@north",
    sourceChannel: "chat",
    occurrences: 3,
    sampleExcerpt: "north shipped twelve",
    firstObservedAt: "2026-11-16T08:00:00Z",
    suggestedTargetId: "ent-1",
    suggestedTargetLabel: "Unit Alpha",
    suggestionConfidenceBps: 8100,
    resolution: null,
  }],
  availableEntities: [{ id: "ent-1", label: "Unit Alpha" }],
  artifacts: [{
    id: "art-1",
    label: "Capture 1",
    sourceChannel: "chat",
    mediaType: "image/svg+xml",
    documentUri: "data:image/svg+xml;charset=utf-8,%3Csvg/%3E",
    blobDigest: digest("1"),
    functionReceiptDigest: digest("2"),
    extractor: "extract.grid",
    extractorVersion: "1.0.0",
    observedAt: "2026-11-16T09:15:00Z",
    windowLabel: "W47",
    markings: [],
    contextMessages: [],
  }],
  rows: [row("row-1"), row("row-2", { findings: [{ id: "x", code: "LAW-1", ruleId: "demo.rule", severity: "error", message: "total differs", fieldName: "quantity", status: "open" }] })],
  supersessions: [],
}

const live = Workspace.cases.Live.make({ scope, artifacts: [] })
const served = ImportTriage.cases.Served.make({ batch })

test("rows read their honest status, and only artifact media the cell authorizes loads", () => {
  const resolved = resolutionsOf(batch)
  expect(batch.rows.map(effectiveRowStatus)).toEqual(["imported_unverified", "quarantined"])
  const partition = partitionRows(batch.rows, resolved)
  expect(partition.eligible.map(({ id }) => id)).toEqual(["row-1"])
  expect(partition.quarantined.map(({ id }) => id)).toEqual(["row-2"])
  expect(mediaSourceOf("https://example.com/a.png").kind).toBe("rejected")
  expect(mediaSourceOf("/v1/blobs/../secret").kind).toBe("rejected")
  expect(mediaSourceOf("/api/host/v1/uploads/abc?x=1")).toEqual({ kind: "cell-media", path: "/v1/uploads/abc?x=1" })
  expect(mediaSourceOf("s3://bucket/key").kind).toBe("cell-scan")
})

test("an alias offers binding only when the cell offers the action, and never preselects the suggestion", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(ImportsPageNoDeps, { scope })
    s.loaded("workspace", live)
      .loaded("triage", served)
      .loaded("offered", ["demo.alias.ignore"])
      .expect(Locator.text("@north")).toExist()
      .expect(Locator.text("Suggested, you decide")).toExist()
      .expect(Locator.text("The cell does not offer you this decision.")).toExist()
      .click(HtmlLocator.role("button", { name: /Ignore/ }))
      .expect(HtmlLocator.role("textbox", { name: "Reason to ignore @north" })).toExist()
      .expect(Locator.text("The cell does not offer you this decision.")).toBeAbsent()
  }).pipe(Effect.scoped, Effect.runSync))

test("the review step keeps zoom, edits and box focus in the page's own state", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(ImportsPageNoDeps, { scope })
    s.loaded("workspace", live)
    s.loaded("triage", served)
    s.loaded("offered", [])
    s.send(ImportsMessage.SelectedStep({ step: "review" }))
    s.loaded("media", "data:image/svg+xml;charset=utf-8,%3Csvg/%3E")
    s.send(ImportsMessage.ClickedZoomIn())
    s.send(ImportsMessage.PressedViewerKey({ key: "ArrowLeft" }))
    expect([s.model.zoom, s.model.panX]).toEqual([125, 40])
    s.send(ImportsMessage.PressedViewerKey({ key: "0" }))
    expect([s.model.zoom, s.model.panX]).toEqual([100, 0])
    s.send(ImportsMessage.PickedRowFilter({ filter: "verified" }))
    s.send(ImportsMessage.ClickedBox({ rowId: "row-1", fieldId: "f-qty" }))
    expect([s.model.rowFilter, s.model.focusedRow, s.model.focusedField]).toEqual(["all", "row-1", "f-qty"])
    s.send(ImportsMessage.UpdatedField({ key: "k", value: "13", baseline: "12" }))
    expect(s.model.edits).toEqual({ k: "13" })
    s.send(ImportsMessage.UpdatedField({ key: "k", value: "12", baseline: "12" }))
    expect(s.model.edits).toEqual({})
  }).pipe(Effect.scoped, Effect.runSync))

test("a triage decision sends the batch's own action once and follows the cell's answer", () =>
  Effect.gen(function* () {
    const screen = triageActionScreen("demo.import.promote")
    expect(screen.calls).toEqual({ send: { actionId: "demo.import.promote", version: "0.1.0", capability: "demo.import.promote" } })
    const s = yield* Story.make(screen.logic, { scope, input: { rowId: "row-1" }, label: "Promote row", busyLabel: "Promoting…", disabled: false, variant: "outline" })
    s.send(TriageActionMessage.ClickedSend()).keepPending(NornCall)
    expect(s.pending.map((run) => run.command.args)).toEqual([{ actionId: "demo.import.promote", input: "{\"rowId\":\"row-1\"}", deadlineMs: 15_000 }])
    s.resolve(NornCall, { outcome: "refused", category: "precondition", code: "law.violated" })
    expect(s.model).toEqual(TriageActionState.Refused({ reason: "The cell refused this decision (law.violated)." }))
    s.send(TriageActionMessage.ClickedBack())
    s.send(TriageActionMessage.ClickedSend()).resolve(NornCall, { outcome: "pending_approval", decisionId: "dec_1" })
    expect(s.model).toEqual(TriageActionState.AwaitingApproval({ decisionId: "dec_1" }))
  }).pipe(Effect.scoped, Effect.runSync))
