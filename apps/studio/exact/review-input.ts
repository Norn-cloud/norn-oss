import * as Schema from "effect/Schema"
import { readDocument } from "../src/lib/exact.ts"

const Strict = { onExcessProperty: "error" as const }
const Text = Schema.String
const Ref = Text.check(Schema.isPattern(/^[A-Za-z0-9._:-]{1,120}$/))
const RecordId = Text.check(Schema.isPattern(/^[A-Za-z0-9_-][A-Za-z0-9._-]{0,119}$/))
const Digest = Text.check(Schema.isPattern(/^(?:sha256:)?[a-f0-9]{64}$/))
const canonical = (digest: string) => "sha256:" + digest.slice(-64)
const PageOrLine = Schema.Union([
  Schema.Number.check(Schema.isInt(), Schema.isBetween({ minimum: 1, maximum: 999999 })),
  Text.check(Schema.isPattern(/^[1-9][0-9]{0,5}$/)),
])
const Count = Schema.Number.check(Schema.isInt(), Schema.isBetween({ minimum: 0, maximum: 1000000 }))
const Location = Schema.Struct({ page: PageOrLine, line: PageOrLine })
const RepeatedPair = Schema.Struct({ first: Location, repeated: Location })
const Amount = Text.check(Schema.isPattern(/^(?:0|[1-9][0-9]*)(?:\.[0-9]+)?$/))
const PageEvidence = Schema.Struct({ page: PageOrLine, schema: Ref, documentDigest: Digest, printedTotal: Schema.optional(Amount) })
const Diagnostic = Schema.Struct({
  status: Schema.Literals(["ambiguous", "balanced"]),
  pages: Schema.Number.check(Schema.isInt(), Schema.isBetween({ minimum: 1, maximum: 100 })),
  rows: Count,
  distinctRows: Count,
  repeatedRows: Count,
  repeatedPairs: Schema.Array(RepeatedPair).check(Schema.isMaxLength(100)),
  repeatedPairsTruncated: Schema.Boolean,
  pageEvidence: Schema.Array(PageEvidence).check(Schema.isMinLength(1), Schema.isMaxLength(100)),
  traversalStartedAtOne: Schema.Boolean,
  reachedEnd: Schema.Boolean,
  windowComplete: Schema.Boolean,
  exactObservedRowSum: Text.check(Schema.isPattern(/^(?:0|[1-9][0-9]*)(?:\.[0-9]+)?$/)),
  singlePrintedTotal: Text.check(Schema.isPattern(/^(?:0|[1-9][0-9]*)(?:\.[0-9]+)?$/)),
  delta: Text.check(Schema.isPattern(/^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?$/)),
  ambiguity: Schema.Literals(["repeated_rows", "amount_mismatch", "none"]),
})
const hasControlFields = Schema.is(Schema.Struct({
  diagnostic: Schema.Struct({
    singlePrintedTotal: Schema.optional(Schema.NullOr(Text)),
    exactObservedRowSum: Schema.optional(Schema.NullOr(Text)),
    status: Schema.optional(Text),
  }),
}))
const ReportEvidence = Schema.Struct({
  caseId: RecordId,
  caseRef: Ref,
  currency: Text.check(Schema.isPattern(/^[A-Z]{3}$/)),
  source: Schema.Struct({
    receiptRef: Ref,
    receiptDigest: Digest,
    receiptSchema: Ref,
    evidenceKey: Ref,
    reportDigest: Digest,
    reportSchema: Ref,
    redactedSourceKey: Ref,
  }),
  sourceLocation: Schema.optional(Location),
  revisionLinkId: Schema.optional(RecordId),
  diagnostic: Diagnostic,
})
export type ParsedReport = {
  ids: Record<string, string>
  input: Record<string, string | number | boolean | null | string[] | number[] | Occurrence[]>
}

const scales: Record<string, number> = {
  AUD: 2, CAD: 2, CHF: 2, EGP: 2, EUR: 2, GBP: 2, JPY: 0, NZD: 2, USD: 2,
}

const supportedCurrencies = Object.keys(scales).join(", ")

const inputFailures = {
  tooLarge: [
    "Report evidence is too large",
    "The summary file exceeds the 64 KB limit. Upload a smaller JSON summary.",
  ],
  unsupportedCurrency: [
    "Unsupported report currency",
    `This currency is not supported. Use ${supportedCurrencies}.`,
  ],
  amountPrecision: [
    "Report amount precision does not match currency",
    "An amount exceeds the supported precision or digit limit for this currency. Keep the original amount. Do not round it to submit this summary.",
  ],
  amountRange: [
    "Report amount exceeds supported range",
    "A reported amount exceeds the supported limit. Check the totals and currency precision.",
  ],
  previousVersion: [
    "Invalid previous report version",
    "The selected revision could not be verified for correction. Refresh and choose the returned report again.",
  ],
  correctionIdentity: [
    "Correction must keep the case reference and currency",
    "The corrected report must keep the same case reference and currency as the returned revision.",
  ],
  unchangedPages: [
    "Correction requires new page evidence",
    "All page fingerprints match the returned report. Attach the corrected source pages. Changing the summary alone can’t resolve a discrepancy.",
  ],
  lostPages: [
    "Correction omits previous evidence",
    "Include all previously reviewed pages and keep per-page printed totals where they were supplied.",
  ],
  changedPage: [
    "Correction changes an unchanged page",
    "An unchanged page moved or its printed total changed. Keep the original page order and totals for unchanged pages.",
  ],
  lostRows: [
    "Correction removes rows from unchanged pages",
    "Adding pages cannot reduce the number of rows already observed. Check the row count or attach the corrected pages.",
  ],
  lostRepeat: [
    "Correction removes a repeated line from unchanged pages",
    "Keep the link between repeated lines on unchanged pages, even if the first occurrence moved. Check the page and line numbers.",
  ],
  revisionLink: [
    "Correction requires a revision link id",
    "The corrected report must include a revision link ID tying it to the returned revision.",
  ],
  incompleteWindow: [
    "Report window is incomplete",
    "The report capture is incomplete. Include the full report from page 1 through the last page.",
  ],
  pageEvidence: [
    "Report page evidence is incomplete or inconsistent",
    "Page fingerprints are incomplete or out of order. Include one entry for every page starting at page 1 using the same report schema.",
  ],
  rowEvidence: [
    "Report row evidence is incomplete or inconsistent",
    "Row counts and repeated-line coordinates do not match. Include at least one distinct row and list every repeated line without truncation.",
  ],
  unknownTotals: [
    "Report financial control is unknown",
    "The report has no confirmed control total or line sum. Keep the original evidence. Missing amounts can’t be treated as zero.",
  ],
  totalsMismatch: [
    "Report totals do not reconcile",
    "The reported difference does not equal the sum of lines minus the printed total. Check the totals.",
  ],
  missingPageTotals: [
    "Printed totals must be supplied for every page",
    "Include a printed total for every page when providing per-page totals, or omit them on all pages.",
  ],
  firstPageTotal: [
    "Page totals do not match the reported first-page total",
    "The printed total for page 1 must match the report printed total.",
  ],
  diagnosticMismatch: [
    "Report diagnostic does not match the evidence",
    "The summary status does not match the totals, per-page totals, or repeated lines.",
  ],
  sourceConflict: [
    "Report source location conflicts with repeated row evidence",
    "The source location must match the first repeated line page and line coordinates.",
  ],
  missingSourceLocation: [
    "Report source location is required when no repeated row is present",
    "Include a source page and line coordinate when no repeated lines are listed.",
  ],
  sourceOutsidePages: [
    "Report source location is outside the page evidence",
    "The source location refers to a page outside the submitted page fingerprints.",
  ],
  tooManyRepeats: [
    "More repeated locations than observed rows",
    "There are more repeated-line coordinates than observed rows. Check the row counts and repeated coordinates.",
  ],
  invalidRepeatLocation: [
    "Repeated row location is invalid",
    "A repeated-line coordinate is invalid. Each repeat must appear after its first occurrence, stay within the page count, and appear only once.",
  ],
} as const satisfies Record<string, readonly [string, string]>

const inputMessages: ReadonlyMap<string, string> = new Map(
  Object.values(inputFailures).map(([internal, guidance]) => [internal, guidance]),
)

function failInput(key: keyof typeof inputFailures): never {
  throw Error(inputFailures[key][0])
}

const fallbackUploadMessage =
  "Choose a valid JSON report summary with the case identity, currency, totals, receipt, and a fingerprint for every page."
const fallbackCorrectionMessage =
  "Choose a valid corrected JSON summary with the same case reference and currency, a revision link ID, totals, receipt, and a fingerprint for every page."

export function reportInputMessage(error: unknown, correcting: boolean): string {
  if (error instanceof Error) {
    const mapped = inputMessages.get(error.message)
    if (mapped !== undefined) return mapped
  }
  return correcting ? fallbackCorrectionMessage : fallbackUploadMessage
}

export function reportScale(currency: string): number | undefined {
  return scales[currency]
}

function amountMinor(value: string, scale: number): number {
  const [whole = "", fraction = ""] = value.split(".")
  if (!whole || whole.length > 13 || fraction.length > scale)
    failInput("amountPrecision")
  const minor = BigInt(whole) * (10n ** BigInt(scale)) + BigInt(fraction.padEnd(scale, "0") || "0")
  if (minor > 1_000_000_000_000n) failInput("amountRange")
  return Number(minor)
}

function signedAmountMinor(value: string, scale: number): bigint {
  const negative = value.startsWith("-")
  const unsigned = negative ? value.slice(1) : value
  const amount = BigInt(amountMinor(unsigned, scale))
  return negative ? -amount : amount
}

const coordinate = (value: number | string) => Number(value)
const Index = Schema.Number.check(Schema.isInt(), Schema.isBetween({minimum:1, maximum:999999}))
const Occurrence = Schema.Struct({page:Index, line:Index, duplicate_page:Index, duplicate_line:Index})
type Occurrence = typeof Occurrence.Type
const StoredPages = Schema.Array(Digest).check(Schema.isMinLength(1), Schema.isMaxLength(100))
const StoredPairs = Schema.Array(Occurrence).check(Schema.isMaxLength(100))

const StoredPageTotals = Schema.Array(
  Schema.Number.check(Schema.isInt(), Schema.isBetween({ minimum: 0, maximum: 1000000000000 })),
).check(Schema.isMaxLength(100))

const PreviousVersion = Schema.Struct({
  id: RecordId,
  case_ref: Ref,
  revision: Schema.Number.check(Schema.isInt(), Schema.isBetween({ minimum: 1, maximum: 999999 })),
  report_digest: Digest,
  currency: Text.check(Schema.isPattern(/^[A-Z]{3}$/)),
  rows: Schema.Number.check(Schema.isInt(), Schema.isBetween({ minimum: 1, maximum: 1000000 })),
  pages: StoredPages,
  totals: StoredPageTotals,
  pairs: StoredPairs,
})

export type PreviousReportVersion = typeof PreviousVersion.Type

export function storedPageTotals(value: unknown, pageCount: number, first: string, repeated: string): readonly number[] {
  const totals = Schema.decodeUnknownSync(StoredPageTotals, Strict)(value)
  if (!Number.isInteger(pageCount) || pageCount < 1 || pageCount > 100 ||
      !/^(?:0|[1-9][0-9]{0,12})$/.test(first) || BigInt(first) > 1_000_000_000_000n ||
      (repeated !== "" && (!/^(?:0|[1-9][0-9]{0,12})$/.test(repeated) || BigInt(repeated) > 1_000_000_000_000n)))
    throw Error("Invalid stored page totals")
  if (totals.length === 0) {
    if (repeated !== "") throw Error("Stored page totals do not match the reviewed summary")
    return totals
  }
  if (totals.length !== pageCount || String(totals[0]) !== first) throw Error("Stored page totals do not match the reviewed summary")
  const varies = totals.some(total => String(total) !== first)
  if ((repeated !== "") !== varies || (varies && !totals.some(total => String(total) === repeated && String(total) !== first)))
    throw Error("Stored page totals do not match the reviewed summary")
  return totals
}

export function storedEvidence(pageDigests: unknown, repeatedPairs: unknown, observed: string) {
  const pages = Schema.decodeUnknownSync(StoredPages,Strict)(pageDigests)
  const pairs = Schema.decodeUnknownSync(StoredPairs,Strict)(repeatedPairs)
  if (pages.some(digest => canonical(digest) !== digest)) throw Error("Invalid page digest")
  if (!/^[1-9][0-9]{0,6}$/.test(observed) || Number(observed) > 1000000) throw Error("Invalid observed row count")
  validateOccurrences(pairs,pages.length,Number(observed))
  return {pages,pairs}
}

function validateOccurrences(pairs: readonly Occurrence[], pages: number, rows: number) {
  const first = new Set(pairs.map(p => p.page + "/" + p.line))
  const seen = new Set<string>()
  if (first.size + pairs.length > rows) failInput("tooManyRepeats")
  for (const pair of pairs) {
    const target = pair.duplicate_page + "/" + pair.duplicate_line
    if (pair.duplicate_page > pages || pair.duplicate_page < pair.page ||
        (pair.duplicate_page === pair.page && pair.duplicate_line <= pair.line) ||
        first.has(target) || seen.has(target)) failInput("invalidRepeatLocation")
    seen.add(target)
  }
}

function validateCorrection(previous: PreviousReportVersion, pages: string[], totals: number[], pairs: Occurrence[], rows: number) {
  const prior = previous.pages.map(canonical)
  if (previous.totals.length && previous.totals.length !== prior.length) failInput("previousVersion")
  if (pages.length < prior.length || totals.length < previous.totals.length) failInput("lostPages")
  const known = new Set(prior)
  if (pages.every(digest => known.has(digest))) failInput("unchangedPages")
  for (const [index,digest] of pages.entries()) {
    if (!known.has(digest)) continue
    if (digest !== prior[index] || (previous.totals.length && totals[index] !== previous.totals[index]))
      failInput("changedPage")
  }
  if (rows < previous.rows && prior.every((digest,index) => pages[index] === digest)) failInput("lostRows")
  const groupOf = new Map<string,string>()
  for (const pair of pairs) groupOf.set(pair.duplicate_page + "/" + pair.duplicate_line,pair.page + "/" + pair.line)
  const remaining = new Map<string,string>()
  for (const pair of previous.pairs) {
    if (pair.page > prior.length || pair.duplicate_page > prior.length) failInput("previousVersion")
    if (prior[pair.duplicate_page - 1] !== pages[pair.duplicate_page - 1]) continue
    const first = pair.page + "/" + pair.line
    const copy = pair.duplicate_page + "/" + pair.duplicate_line
    const root = groupOf.get(copy) ?? copy
    if (prior[pair.page - 1] === pages[pair.page - 1] && root !== first) failInput("lostRepeat")
    if (remaining.has(first) && remaining.get(first) !== root) failInput("lostRepeat")
    remaining.set(first,root)
  }
}

function summaryDocument(text:string) {
  try {
    const { document, numbers } = readDocument<unknown>(text, "recorded")
    if (Array.from(numbers.values()).some(n => !/^(?:0|[1-9][0-9]{0,6})$/.test(n))) throw Error("Invalid report count")
    return document
  } catch {
    throw Error("Invalid report evidence")
  }
}

export function parseReport(text: string, previous?: PreviousReportVersion): ParsedReport {
  if (text.length > 65536 || new TextEncoder().encode(text).byteLength > 65536) failInput("tooLarge")
  const document = summaryDocument(text)
  if (hasControlFields(document) && (document.diagnostic.status === "unknown" ||
      typeof document.diagnostic.singlePrintedTotal !== "string" || typeof document.diagnostic.exactObservedRowSum !== "string"))
    failInput("unknownTotals")
  let report: typeof ReportEvidence.Type
  try { report = Schema.decodeUnknownSync(ReportEvidence, Strict)(document) }
  catch { throw Error("Invalid report evidence") }

  const scale = reportScale(report.currency)
  if (scale === undefined) failInput("unsupportedCurrency")
  if (previous) {
    try { Schema.decodeUnknownSync(PreviousVersion, Strict)(previous) }
    catch { failInput("previousVersion") }
  }
  if (previous && (previous.case_ref !== report.caseRef || previous.currency !== report.currency))
    failInput("correctionIdentity")

  const diagnostic = report.diagnostic
  if (!diagnostic.windowComplete || !diagnostic.traversalStartedAtOne || !diagnostic.reachedEnd)
    failInput("incompleteWindow")
  if (diagnostic.pages !== diagnostic.pageEvidence.length || diagnostic.pageEvidence.some((page, index) =>
    coordinate(page.page) !== index + 1 || page.schema !== report.source.reportSchema))
    failInput("pageEvidence")
  if (diagnostic.distinctRows < 1 || diagnostic.distinctRows + diagnostic.repeatedRows !== diagnostic.rows ||
      diagnostic.repeatedPairsTruncated || diagnostic.repeatedPairs.length !== diagnostic.repeatedRows)
    failInput("rowEvidence")

  const rowSum = amountMinor(diagnostic.exactObservedRowSum, scale)
  const printedTotal = amountMinor(diagnostic.singlePrintedTotal, scale)
  const delta = signedAmountMinor(diagnostic.delta, scale)
  if (BigInt(rowSum) - BigInt(printedTotal) !== delta) failInput("totalsMismatch")
  const declaredPageTotals = diagnostic.pageEvidence.map(page => page.printedTotal)
  const hasPageTotals = declaredPageTotals.some(total => total !== undefined)
  if (hasPageTotals && declaredPageTotals.some(total => total === undefined))
    failInput("missingPageTotals")
  const pagePrintedTotals = hasPageTotals ? declaredPageTotals.map(total => amountMinor(total!, scale)) : []
  if (hasPageTotals && (pagePrintedTotals[0] !== printedTotal || pagePrintedTotals.length !== diagnostic.pages))
    failInput("firstPageTotal")
  const firstDifferentPageTotal = pagePrintedTotals.find(total => total !== printedTotal)
  const pageTotalsVary = firstDifferentPageTotal !== undefined
  const expectedStatus = diagnostic.repeatedRows > 0 || delta !== 0n || pageTotalsVary ? "ambiguous" : "balanced"
  const expectedAmbiguity = diagnostic.repeatedRows > 0 ? "repeated_rows" : delta !== 0n || pageTotalsVary ? "amount_mismatch" : "none"
  if (diagnostic.status !== expectedStatus || diagnostic.ambiguity !== expectedAmbiguity)
    failInput("diagnosticMismatch")

  const firstRepeat = diagnostic.repeatedPairs[0]
  if (firstRepeat && report.sourceLocation &&
      (coordinate(report.sourceLocation.page) !== coordinate(firstRepeat.first.page) ||
       coordinate(report.sourceLocation.line) !== coordinate(firstRepeat.first.line)))
    failInput("sourceConflict")
  const primaryLocation = firstRepeat?.first ?? report.sourceLocation
  if (!primaryLocation) failInput("missingSourceLocation")
  if (coordinate(primaryLocation.page) > diagnostic.pages) failInput("sourceOutsidePages")
  const repeatedPairs = diagnostic.repeatedPairs.map(({first,repeated}) => ({
    page:coordinate(first.page), line:coordinate(first.line),
    duplicate_page:coordinate(repeated.page), duplicate_line:coordinate(repeated.line),
  }))
  validateOccurrences(repeatedPairs,diagnostic.pages,diagnostic.rows)
  const pageDigests = diagnostic.pageEvidence.map(page => canonical(page.documentDigest))
  const input: ParsedReport["input"] = {
    case_ref: report.caseRef,
    currency: report.currency,
    source_receipt_ref: report.source.receiptRef,
    source_evidence_key: report.source.evidenceKey,
    report_schema: report.source.reportSchema,
    receipt_schema: report.source.receiptSchema,
    report_digest: canonical(report.source.reportDigest),
    receipt_digest: canonical(report.source.receiptDigest),
    observed_rows: diagnostic.rows,
    page_digests: pageDigests,
    repeated_pairs: repeatedPairs,
    page: coordinate(primaryLocation.page),
    line: coordinate(primaryLocation.line),
    redacted_source_key: report.source.redactedSourceKey,
    printed_total_minor: printedTotal,
    repeated_printed_total_minor: firstDifferentPageTotal ?? null,
    page_printed_totals_minor: pagePrintedTotals,
    line_total_minor: rowSum,
    outstanding_signal_count: delta !== 0n || pageTotalsVary ? 1 : 0,
    repeated_rows: diagnostic.repeatedRows,
    window_complete: true,
    duplicate_page: firstRepeat ? coordinate(firstRepeat.repeated.page) : null,
    duplicate_line: firstRepeat ? coordinate(firstRepeat.repeated.line) : null,
  }

  if (!previous) return { ids: { report_case: report.caseId }, input: { id: report.caseId, ...input } }
  if (!report.revisionLinkId) failInput("revisionLink")
  validateCorrection(previous,pageDigests,pagePrintedTotals,repeatedPairs,diagnostic.rows)
  return {
    ids: { prior_case: previous.id, revised_case: report.caseId, revision_link: report.revisionLinkId },
    input: {
      id: report.caseId,
      revision_link_id: report.revisionLinkId,
      case_ref: report.caseRef,
      previous_revision: previous.revision,
      expected_report_digest: canonical(previous.report_digest),
      ...Object.fromEntries(Object.entries(input).filter(([key]) => key !== "case_ref")),
    },
  }
}
