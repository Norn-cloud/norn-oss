import { expect, test } from "bun:test"
import { join } from "node:path"
import { createHttpTransport } from "@norn/authoring/client"
import { withSignedCell } from "@norn/authoring/testing"
import { parseReport, type PreviousReportVersion } from "../exact/review-input.ts"

const project = join(import.meta.dir, "../packs/report-reconciliation")
const opener = { subject: "author", role: "member", domainRoles: ["report_reconciliation_opener"] } as const
const reviewer = { subject: "reviewer", role: "member", domainRoles: ["report_reconciliation_reviewer"] } as const
const digest = (id: number) => "sha256:" + id.toString(16).padStart(64, "0")

const scenarios = [
  [5, 5, 2, "clear"], [5, 6, 2, "clear"], [5, 5, 5, "clear"], [5, 6, 5, "clear"],
  [12, 1, 12, "clear"], [13, 1, 13, "clear"], [100, 1, 100, "clear"],
  [100, 100, 100, "retain"], [100, 100, 100, "replace"],
  [100, 100, 1, "roots"], [100, 100, 1, "regroup"],
] as const

function correction([pages, pairs, changed, mode]: typeof scenarios[number], serial: number) {
  const ref = ["report", pages, pairs, changed, mode].join("-")
  const source = (serial + 1) * 1000
  function copyPage(index: number) {
    switch (mode) {
      case "roots": return 2
      case "retain": return 2 + index % (pages - 2)
      case "regroup": return 2 + index % (pages - 1)
      case "clear":
      case "replace": return changed
    }
  }
  const copies = Array.from({ length: pairs }, (_, index) => ({
    page: 1, line: mode === "roots" ? index + 1 : 1,
    duplicate_page: copyPage(index), duplicate_line: index + 1,
  }))
  const corrected = () => {
    switch (mode) {
      case "clear": return []
      case "retain": return copies
      case "replace": return copies.map(pair => ({ ...pair, duplicate_line: pair.duplicate_line + pairs }))
      case "roots": return copies.map(pair => ({ ...pair, duplicate_page: 1, duplicate_line: pair.duplicate_line + pairs }))
      case "regroup": return copies.slice(1).map(pair => ({ ...pair, page: 2, line: 1 }))
    }
  }
  const prior: PreviousReportVersion = {
    id: ref + "-1", case_ref: ref, revision: 1, currency: "USD", report_digest: digest(source + 1),
    rows: mode === "roots" ? 2 * pairs : pairs + 1, pairs: copies,
    pages: Array.from({ length: pages }, (_, index) => digest(index + 1)),
    totals: Array.from({ length: pages }, (_, index) => changed > 1 && index + 1 === changed ? 475 : 500),
  }
  const parse = (revision: number) => {
    const correcting = revision === 2
    const id = ref + "-" + revision
    const links = correcting ? corrected() : copies
    const text = JSON.stringify({
      caseId: id, caseRef: ref, currency: "USD", sourceLocation: { page: links[0]?.page ?? 1, line: 1 },
      ...(correcting ? { revisionLinkId: ref + "-link" } : {}),
      source: {
        receiptRef: "receipt-" + id, evidenceKey: "evidence-" + id, redactedSourceKey: "summary",
        receiptSchema: "receipt-v1", reportSchema: "report-v1",
        receiptDigest: digest(source + 2 + revision), reportDigest: digest(source + revision),
      },
      diagnostic: {
        pages, rows: prior.rows, distinctRows: prior.rows - links.length, repeatedRows: links.length,
        status: links.length ? "ambiguous" : "balanced", ambiguity: links.length ? "repeated_rows" : "none",
        repeatedPairsTruncated: false, repeatedPairs: links.map(pair => ({
          first: { page: pair.page, line: pair.line }, repeated: { page: pair.duplicate_page, line: pair.duplicate_line },
        })),
        pageEvidence: prior.pages.map((original, index) => ({
          page: index + 1, schema: "report-v1",
          documentDigest: correcting && index + 1 === changed ? digest(101) : original,
          printedTotal: !correcting && prior.totals[index] === 475 ? "4.75" : "5.00",
        })),
        traversalStartedAtOne: true, reachedEnd: true, windowComplete: true,
        exactObservedRowSum: "5.00", singlePrintedTotal: "5.00", delta: "0.00",
      },
    })
    expect(new TextEncoder().encode(text).byteLength).toBeLessThanOrEqual(65536)
    return parseReport(text, correcting ? prior : undefined)
  }
  return { ref, mode, prior, open: parse(1), revise: parse(2) }
}

test("signed corrections keep page positions, totals and all repeated rows at the input limits", async () => {
  await withSignedCell({ project, orgId: "org_demo", environmentId: "dev" }, async cell => {
    const author = cell.transport(opener)
    const review = cell.transport(reviewer)
    const action = "report_reconciliation.submit_correction"
    const objectType = "report_reconciliation.ReconciliationCase"
    const elsewhere = createHttpTransport({
      baseUrl: cell.baseUrl, orgId: "org_elsewhere", environmentId: "dev",
      headers: () => ({ authorization: cell.authorization(opener) }),
    })
    const replays = []
    for (const [serial, scenario] of scenarios.entries()) {
      const { ref, mode, prior, open, revise } = correction(scenario, serial)
      const created = await author.submit("report_reconciliation.open_case", open, { idempotencyKey: "open-" + ref })
      expect(created).toMatchObject({ ok: true })
      const returned = await review.submit("report_reconciliation.decide_case", {
        ids: open.ids,
        input: {
          expected_id: prior.id, expected_revision: 1, expected_report_digest: prior.report_digest,
          decision: "correction_requested", reason: "Recheck the reported page evidence and repeated entries",
        },
      }, { idempotencyKey: "return-" + ref })
      expect(returned).toMatchObject({ ok: true })
      if (mode === "regroup") {
        const denied = await author.submit(action, {
          ids: revise.ids,
          input: { ...revise.input, repeated_pairs: prior.pairs.slice(2).map(pair => ({ ...pair, page: 2, line: 1 })),
            repeated_rows: 98, duplicate_line: 3, duplicate_page: 4 },
        }, { idempotencyKey: "split-" + ref })
        expect(denied).toMatchObject({ ok: false, refusal: { code: "report_reconciliation.reused_evidence" } })
        expect(denied).not.toHaveProperty("receiptHash")
      }
      if (mode === "retain") {
        const before = await review.load(objectType, prior.id)
        const denied = await review.submit(action, revise, { idempotencyKey: "reviewer-" + ref })
        expect(denied).toMatchObject({ ok: false, refusal: { code: "action.permission_denied" } })
        expect(denied).not.toHaveProperty("receiptHash")
        for (const [label, patch] of [
          ["drop", { repeated_pairs: prior.pairs.slice(0, -1), repeated_rows: 99 }],
          ["totals", {
            page_printed_totals_minor: prior.totals.map((_, index) => index === 1 ? 499 : 500),
            repeated_printed_total_minor: 499, outstanding_signal_count: 1,
          }],
          ["move", { page_digests: prior.pages.map((value, index) => index === 1 ? digest(1) : index === 99 ? digest(101) : value) }],
        ] as const) {
          const rejected = await author.submit(action, {
            ids: revise.ids, input: { ...revise.input, ...patch },
          }, { idempotencyKey: label + "-" + ref })
          expect(rejected).toMatchObject({ ok: false, refusal: { code: "report_reconciliation.reused_evidence" } })
          expect(rejected).not.toHaveProperty("receiptHash")
        }
        expect(await review.load(objectType, prior.id)).toEqual(before)
      }
      const intent = { idempotencyKey: "amend-" + ref }
      const current = await author.submit(action, revise, intent)
      expect(current).toMatchObject({ ok: true })
      if (!current.ok) throw Error(current.refusal.code)
      if (mode === "retain") {
        const foreign = await elsewhere.submit(action, revise, intent)
        expect(foreign).toMatchObject({ ok: false, refusal: { code: "scope.denied" } })
        expect(foreign).not.toHaveProperty("receiptHash")
        const changed = await author.submit(action, {
          ids: revise.ids, input: { ...revise.input, report_digest: digest(999) },
        }, intent)
        expect(changed).toMatchObject({ ok: false, refusal: { code: "action.idempotency_conflict" } })
        expect(changed).not.toHaveProperty("receiptHash")
      }
      const stored = await review.load(objectType, ref + "-2")
      expect(stored).toMatchObject({ values: {
        report_digest: revise.input.report_digest,
        page_digests: revise.input.page_digests, page_printed_totals_minor: revise.input.page_printed_totals_minor,
        repeated_pairs: revise.input.repeated_pairs, observed_rows: prior.rows,
      } })
      replays.push({ revise, intent, receiptHash: current.receiptHash, id: ref + "-2", stored })
    }
    await cell.restart()
    for (const { revise, intent, receiptHash, id, stored } of replays) {
      expect(await cell.transport(opener).submit(action, revise, intent)).toMatchObject({ ok: true, receiptHash })
      expect(await cell.transport(reviewer).load(objectType, id)).toEqual(stored)
    }
  })
}, { timeout: 120_000 })
