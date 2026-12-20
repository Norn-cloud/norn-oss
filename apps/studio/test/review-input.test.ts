import { expect, test } from "bun:test"
import { parseReport, reportInputMessage, reportScale, storedPageTotals, type PreviousReportVersion } from "../exact/review-input.ts"

const hash = (char: string) => `sha256:${char.repeat(64)}`
const evidence = () => ({
  caseId: "case-1",
  caseRef: "report-1",
  currency: "USD",
  source: {
    receiptRef: "receipt-1",
    receiptDigest: hash("a"),
    receiptSchema: "receipt-v1",
    evidenceKey: "evidence-1",
    reportDigest: hash("b"),
    reportSchema: "report-v1",
    redactedSourceKey: "source-redacted-1",
  },
  diagnostic: {
    status: "ambiguous",
    pages: 3,
    rows: 3,
    distinctRows: 2,
    repeatedRows: 1,
    repeatedPairs: [{ first: { page: "1", line: 2 }, repeated: { page: "2", line: 2 } }],
    repeatedPairsTruncated: false,
    pageEvidence: [1, 2, 3].map((page, index) => ({
      page,
      schema: "report-v1",
      documentDigest: hash(String(index + 1)),
      printedTotal: undefined as string | undefined,
    })),
    traversalStartedAtOne: true,
    reachedEnd: true,
    windowComplete: true,
    exactObservedRowSum: "2160.00",
    singlePrintedTotal: "1440.00",
    delta: "720.00",
    ambiguity: "repeated_rows",
  },
})

const encode = (input: unknown) => JSON.stringify(input)

test("normalizes submitted report evidence into a bounded open_case command", () => {
  const parsed = parseReport(encode(evidence()))

  expect(parsed.ids).toEqual({ report_case: "case-1" })
  expect(parsed.input).toMatchObject({
    id: "case-1",
    case_ref: "report-1",
    currency: "USD",
    source_receipt_ref: "receipt-1",
    source_evidence_key: "evidence-1",
    report_schema: "report-v1",
    receipt_schema: "receipt-v1",
    printed_total_minor: 144000,
    line_total_minor: 216000,
    observed_rows: 3,
    page_digests: [hash("1"),hash("2"),hash("3")],
    repeated_pairs: [{page:1,line:2,duplicate_page:2,duplicate_line:2}],
    repeated_rows: 1,
    duplicate_page: 2,
    duplicate_line: 2,
    window_complete: true,
  })
})

test("normalizes a correction against the pinned previous version", () => {
  const current = evidence() as ReturnType<typeof evidence> & { revisionLinkId: string }
  current.revisionLinkId = "link-2"
  current.caseId = "case-2"
  const parsed = parseReport(encode(current), {
    id: "case-1",
    case_ref: "report-1",
    revision: 1,
    report_digest: "b".repeat(64),
    currency: "USD",
    rows:3, pages: [hash("1"),hash("4"),hash("3")], totals: [], pairs: [],
  })

  expect(parsed.ids).toEqual({ prior_case: "case-1", revised_case: "case-2", revision_link: "link-2" })
  expect(parsed.input).toMatchObject({
    id: "case-2",
    revision_link_id: "link-2",
    previous_revision: 1,
    expected_report_digest: hash("b"),
    case_ref: "report-1",
  })
})

test("rejects incomplete windows, bad page evidence, bad arithmetic, and unknown payload fields", () => {
  const incomplete = evidence()
  incomplete.diagnostic.windowComplete = false
  expect(() => parseReport(encode(incomplete))).toThrow("Report window is incomplete")

  const badHash = evidence()
  badHash.diagnostic.pageEvidence[1]!.documentDigest = "not-a-digest"
  expect(() => parseReport(encode(badHash))).toThrow("Invalid report evidence")

  const badArithmetic = evidence()
  badArithmetic.diagnostic.delta = "719.99"
  expect(() => parseReport(encode(badArithmetic))).toThrow("Report totals do not reconcile")

  expect(() => parseReport(encode({ ...evidence(), actor: "reviewer" }))).toThrow("Invalid report evidence")
})

test("retains every per-page printed amount and reports disagreements", () => {
  const report = evidence()
  report.diagnostic.pageEvidence[0]!.printedTotal = "1440.00"
  report.diagnostic.pageEvidence[1]!.printedTotal = "1400.00"
  report.diagnostic.pageEvidence[2]!.printedTotal = "1420.00"
  report.diagnostic.ambiguity = "repeated_rows"
  const parsed = parseReport(encode(report))
  expect(parsed.input.page_printed_totals_minor).toEqual([144000, 140000, 142000])
  expect(parsed.input.printed_total_minor).toBe(144000)
  expect(parsed.input.repeated_printed_total_minor).toBe(140000)
  expect(parsed.input.outstanding_signal_count).toBe(1)

  const partial = evidence()
  partial.diagnostic.pageEvidence[1]!.printedTotal = "1400.00"
  expect(() => parseReport(encode(partial))).toThrow("Printed totals must be supplied for every page")

  const firstDiffers = evidence()
  firstDiffers.diagnostic.pageEvidence.forEach((page, index) => {
    page.printedTotal = index === 0 ? "1400.00" : "1440.00"
  })
  expect(() => parseReport(encode(firstDiffers))).toThrow("Page totals do not match the reported first-page total")
})

test("validates stored per-page totals against the scoped case projection", () => {
  expect(storedPageTotals([], 3, "144000", "")).toEqual([])
  expect(storedPageTotals([144000, 140000, 142000], 3, "144000", "140000"))
    .toEqual([144000, 140000, 142000])
  expect(() => storedPageTotals([144000, 140000], 3, "144000", "140000")).toThrow()
  expect(() => storedPageTotals([144000, 140000], 2, "144001", "140000")).toThrow()
  expect(() => storedPageTotals([144000, 144000], 2, "144000", "140000")).toThrow()
  expect(() => storedPageTotals([144000, 140000], 2, "144000", "144000")).toThrow()
  expect(() => storedPageTotals([], 3, "144000", "140000")).toThrow()
})

test("keeps a repeated-row signal even when the reported totals agree", () => {
  const input = evidence()
  input.diagnostic.exactObservedRowSum = "1440.00"
  input.diagnostic.delta = "0.00"
  const parsed = parseReport(encode(input))

  expect(parsed.input.line_total_minor).toBe(144000)
  expect(parsed.input.repeated_rows).toBe(1)
  expect(parsed.input.duplicate_page).toBe(2)
})

test("rejects duplicate keys, rounded counts, empty reports and contradictory row coordinates", () => {
  const text = encode(evidence())
  for (const corrupt of [
    text.replace('"caseId":', '"caseId":"other","caseId":'),
    text.replace('"pages":3', '"pages":3.0000000000000001'),
    text.replace('"pages":3', '"pages":3e0'),
  ]) expect(() => parseReport(corrupt)).toThrow()
  const item = evidence()
  const data = item.diagnostic
  data.distinctRows = 0
  data.rows = 1
  expect(() => parseReport(encode(item))).toThrow()
  data.rows = 5
  data.distinctRows = 3
  data.repeatedRows = 2
  data.repeatedPairs.push(data.repeatedPairs[0]!)
  expect(() => parseReport(encode(item))).toThrow()
  data.repeatedPairs[1] = {first:{page:"2",line:2},repeated:{page:"3",line:3}}
  expect(() => parseReport(encode(item))).toThrow()
  data.repeatedPairs[1] = {first:{page:"1",line:2},repeated:{page:"1",line:1}}
  expect(() => parseReport(encode(item))).toThrow()
  data.repeatedPairs[1] = {first:{page:"1",line:2},repeated:{page:"3",line:3}}
  expect(parseReport(encode(item)).input.repeated_pairs).toEqual([
    {page:1,line:2,duplicate_page:2,duplicate_line:2},
    {page:1,line:2,duplicate_page:3,duplicate_line:3},
  ])
})

test("normalizes supplied and bare digests to one identity", () => {
  const report = evidence()
  report.source.reportDigest = "d".repeat(64)
  expect(parseReport(encode(report)).input.report_digest).toBe(hash("d"))
})

test("supports only explicit currency scales", () => {
  expect(reportScale("USD")).toBe(2)
  expect(reportScale("EGP")).toBe(2)
  expect(reportScale("JPY")).toBe(0)
  expect(reportScale("XXX")).toBeUndefined()

  const unsupported = evidence()
  unsupported.currency = "XXX"
  expect(() => parseReport(encode(unsupported))).toThrow("Unsupported report currency")

  const imprecise = evidence()
  imprecise.diagnostic.exactObservedRowSum = "2160.001"
  expect(() => parseReport(encode(imprecise))).toThrow("Report amount precision does not match currency")
})

const captureError = (fn: () => unknown): unknown => {
  try {
    fn()
  } catch (error) {
    return error
  }
  throw Error("Expected parser failure")
}

const priorVersion = (): PreviousReportVersion => ({
  id: "case-1",
  case_ref: "report-1",
  revision: 1,
  report_digest: hash("b"),
  currency: "USD",
  rows:3, pages: [hash("1"),hash("2"),hash("3")], totals: [], pairs: [{page:1,line:2,duplicate_page:2,duplicate_line:2}],
})

test("corrections require fresh pages and retain the evidence on every untouched page", () => {
  const prior = priorVersion()
  const changed = { ...evidence(), caseId:"case-2", revisionLinkId:"link-2" }
  const parse = () => parseReport(encode(changed),prior)
  for (const page of changed.diagnostic.pageEvidence) page.documentDigest = page.documentDigest.slice(7)
  expect(parse).toThrow("Correction requires new page evidence")
  changed.diagnostic.pageEvidence[2]!.documentDigest = hash("d")
  expect(parse().input.repeated_rows).toBe(1)
  changed.diagnostic.pageEvidence[0]!.documentDigest = hash("2")
  expect(parse).toThrow("Correction changes an unchanged page")
  changed.diagnostic.pageEvidence[0]!.documentDigest = hash("1")
  const cleared = { ...changed, sourceLocation:{page:1,line:2},
    diagnostic:{...changed.diagnostic,repeatedRows:0,distinctRows:3,repeatedPairs:[],ambiguity:"amount_mismatch"} }
  expect(() => parseReport(encode(cleared),prior)).toThrow("Correction removes a repeated line")
  changed.diagnostic.pageEvidence[1]!.documentDigest = hash("e")
  expect(parseReport(encode(cleared),prior).input.repeated_rows).toBe(0)
  expect(() => parseReport(encode(cleared),{...prior, pages:[]})).toThrow("Invalid previous report version")
  expect(() => parseReport(encode(cleared),{...prior, totals:[144000]})).toThrow("Invalid previous report version")
  expect(() => parseReport(encode(cleared),{...prior, totals:[144000,141000,144000]})).toThrow("omits previous evidence")
})

test("corrections retain related rows after the original occurrence changes", () => {
  const prior = priorVersion()
  const file = { ...evidence(), caseId:"case-2", revisionLinkId:"link-2" }
  file.diagnostic.pageEvidence[0]!.documentDigest = hash("7")
  const cleared = { ...file, sourceLocation:{page:1,line:2},
    diagnostic:{...file.diagnostic,repeatedRows:0,distinctRows:3,repeatedPairs:[],ambiguity:"amount_mismatch"} }
  const parse = (input: unknown, previous: PreviousReportVersion) => parseReport(JSON.stringify(input),previous)
  for (const page of [2,3]) {
    const group = {...prior, pairs:[{page:1,line:2,duplicate_page:page,duplicate_line:4},...prior.pairs]}
    expect(() => parse(cleared,group)).toThrow("Correction removes a repeated line")
    expect(() => parse(file,group)).toThrow("Correction removes a repeated line")
    const retained = {...file, diagnostic:{...file.diagnostic,repeatedPairs:[
      {first:{page:2,line:2},repeated:{page,line:4}},
    ]}}
    expect(parse(retained,group).input.repeated_pairs)
      .toEqual([{page:2,line:2,duplicate_page:page,duplicate_line:4}])
    const split = {...retained,diagnostic:{...retained.diagnostic,repeatedPairs:[
      {first:{page:2,line:2},repeated:{page,line:5}},
    ]}}
    expect(() => parse(split,group)).toThrow("Correction removes a repeated line")
  }
})

test("appending evidence alone cannot subtract previously observed rows", () => {
  const prior = {...priorVersion(),rows:4}
  const file = { ...evidence(), caseId:"case-2", revisionLinkId:"link-2" }
  file.diagnostic.pageEvidence.push({page:4,documentDigest:hash("4"),printedTotal:undefined,schema:"report-v1"})
  file.diagnostic.pages = 4
  const parse = () => parseReport(encode(file),prior)
  expect(parse).toThrow("Correction removes rows")
  expect(reportInputMessage(captureError(parse),true)).toContain("Adding pages")
  file.diagnostic.rows++
  file.diagnostic.distinctRows++
  expect(parse().input.observed_rows).toBe(4)
})

test("missing amounts and unknown controls never become zero", () => {
  const file = evidence()
  for (const missing of [{singlePrintedTotal:null},{exactObservedRowSum:undefined},{status:"unknown"}]) {
    const err = captureError(() => parseReport(encode({...file, diagnostic:{...file.diagnostic,...missing}})))
    expect(reportInputMessage(err,false)).toContain("Missing amounts")
  }
  expect(parseReport(encode({...file,diagnostic:{...file.diagnostic,singlePrintedTotal:"0.00",
    exactObservedRowSum:"0.00",delta:"0.00"}})).input.printed_total_minor).toBe(0)
})

test("maps known parser failures to concise guidance across all failure categories", () => {
  const oversized = encode(evidence()) + " ".repeat(66000)
  const oversizedErr = captureError(() => parseReport(oversized))
  expect(oversizedErr).toBeInstanceOf(Error)
  expect((oversizedErr as Error).message).toBe("Report evidence is too large")
  expect(reportInputMessage(oversizedErr, false)).toContain("64 KB")

  const multibyte = encode(evidence()) + "é".repeat(33000)
  expect(multibyte.length).toBeLessThanOrEqual(65536)
  const multibyteErr = captureError(() => parseReport(multibyte))
  expect((multibyteErr as Error).message).toBe("Report evidence is too large")
  expect(reportInputMessage(multibyteErr, true)).toContain("64 KB")

  const badPageOrder = evidence()
  badPageOrder.diagnostic.pageEvidence[1]!.page = 4
  expect(reportInputMessage(captureError(() => parseReport(encode(badPageOrder))), false))
    .toContain("Page fingerprints")

  const incomplete = evidence()
  incomplete.diagnostic.windowComplete = false
  expect(reportInputMessage(captureError(() => parseReport(encode(incomplete))), false))
    .toContain("page 1")

  const badTotals = evidence()
  badTotals.diagnostic.delta = "719.99"
  expect(reportInputMessage(captureError(() => parseReport(encode(badTotals))), false))
    .toContain("printed total")

  const partialTotals = evidence()
  partialTotals.diagnostic.pageEvidence[0]!.printedTotal = "1440.00"
  expect(reportInputMessage(captureError(() => parseReport(encode(partialTotals))), false))
    .toContain("every page")

  const firstPageMismatch = evidence()
  firstPageMismatch.diagnostic.pageEvidence.forEach((page, index) => {
    page.printedTotal = index === 0 ? "1400.00" : "1440.00"
  })
  expect(reportInputMessage(captureError(() => parseReport(encode(firstPageMismatch))), false))
    .toContain("page 1")

  const badStatus = evidence()
  badStatus.diagnostic.status = "balanced"
  expect(reportInputMessage(captureError(() => parseReport(encode(badStatus))), false))
    .toContain("summary status")

  const unsupportedCurrency = evidence()
  unsupportedCurrency.currency = "ZZZ"
  const currencyMessage = reportInputMessage(captureError(() => parseReport(encode(unsupportedCurrency))), false)
  expect(currencyMessage).toContain("currency")
  expect(currencyMessage).not.toContain("ZZZ")

  const badPrecision = evidence()
  badPrecision.diagnostic.exactObservedRowSum = "2160.001"
  const precisionMessage = reportInputMessage(captureError(() => parseReport(encode(badPrecision))), false)
  expect(precisionMessage).toContain("precision")
  expect(precisionMessage).toContain("Do not round")
  expect(precisionMessage).not.toContain("2160.001")

  const outOfRange = evidence()
  outOfRange.diagnostic.exactObservedRowSum = "10000000000.01"
  outOfRange.diagnostic.delta = "9999998560.01"
  expect(reportInputMessage(captureError(() => parseReport(encode(outOfRange))), false))
    .toContain("supported limit")

  const wrongCase = evidence() as ReturnType<typeof evidence> & { revisionLinkId: string }
  wrongCase.caseId = "case-2"
  wrongCase.caseRef = "report-other"
  wrongCase.revisionLinkId = "link-2"
  const identityMessage = reportInputMessage(captureError(() => parseReport(encode(wrongCase), priorVersion())), true)
  expect(identityMessage).toContain("case reference and currency")
  expect(identityMessage).not.toContain("report-other")

  const missingLink = evidence()
  missingLink.caseId = "case-2"
  expect(reportInputMessage(captureError(() => parseReport(encode(missingLink), priorVersion())), true))
    .toContain("revision link")

  const badPrevious = { ...priorVersion(), report_digest: "not-a-digest" }
  expect(reportInputMessage(captureError(() => parseReport(encode(evidence()), badPrevious)), true))
    .toContain("selected revision")

  const truncatedRepeats = evidence()
  truncatedRepeats.diagnostic.repeatedPairsTruncated = true
  expect(reportInputMessage(captureError(() => parseReport(encode(truncatedRepeats))), false))
    .toContain("repeated-line coordinates")

  const conflictSource = evidence() as ReturnType<typeof evidence> & { sourceLocation: { page: number; line: number } }
  conflictSource.sourceLocation = { page: 1, line: 9 }
  expect(reportInputMessage(captureError(() => parseReport(encode(conflictSource))), false))
    .toContain("first repeated line")

  const noRepeatsNoSource = evidence()
  noRepeatsNoSource.diagnostic.rows = 2
  noRepeatsNoSource.diagnostic.distinctRows = 2
  noRepeatsNoSource.diagnostic.repeatedRows = 0
  noRepeatsNoSource.diagnostic.repeatedPairs = []
  noRepeatsNoSource.diagnostic.exactObservedRowSum = "1440.00"
  noRepeatsNoSource.diagnostic.delta = "0.00"
  noRepeatsNoSource.diagnostic.status = "balanced"
  noRepeatsNoSource.diagnostic.ambiguity = "none"
  expect(reportInputMessage(captureError(() => parseReport(encode(noRepeatsNoSource))), false))
    .toContain("source page and line")

  const sourceOutside = { ...noRepeatsNoSource, sourceLocation: { page: 5, line: 1 } }
  expect(reportInputMessage(captureError(() => parseReport(encode(sourceOutside))), false))
    .toContain("page fingerprints")

  const badRepeatOrder = evidence()
  badRepeatOrder.diagnostic.repeatedPairs = [{ first: { page: "2", line: 2 }, repeated: { page: "1", line: 1 } }]
  expect(reportInputMessage(captureError(() => parseReport(encode(badRepeatOrder))), false))
    .toContain("repeated-line coordinate")

  const tooManyRepeats = evidence()
  tooManyRepeats.diagnostic.rows = 3
  tooManyRepeats.diagnostic.distinctRows = 1
  tooManyRepeats.diagnostic.repeatedRows = 2
  tooManyRepeats.diagnostic.repeatedPairs = [
    { first: { page: "1", line: 1 }, repeated: { page: "2", line: 1 } },
    { first: { page: "1", line: 2 }, repeated: { page: "2", line: 2 } },
  ]
  expect(reportInputMessage(captureError(() => parseReport(encode(tooManyRepeats))), false))
    .toContain("observed rows")
})

test("redacts schema and unrecognized errors into safe upload or correction guidance", () => {
  const secret = "sensitive-payload-sentinel-98765"
  const uploadFallback = reportInputMessage(Error("Invalid report evidence"), false)
  const correctionFallback = reportInputMessage(Error("Invalid report evidence"), true)

  expect(uploadFallback).not.toBe(correctionFallback)
  expect(uploadFallback).toContain("fingerprint")
  expect(correctionFallback).toContain("revision link")

  const schemaErr = captureError(() => parseReport(encode({ ...evidence(), unexpected: secret })))
  expect(reportInputMessage(schemaErr, false)).toBe(uploadFallback)
  expect(reportInputMessage(schemaErr, true)).toBe(correctionFallback)

  const jsonErr = captureError(() => parseReport(`{${secret}`))
  expect(reportInputMessage(jsonErr, false)).toBe(uploadFallback)
  expect(reportInputMessage(jsonErr, true)).toBe(correctionFallback)

  for (const unknown of [
    Error(secret),
    Error(`Unsupported report currency: ${secret}`),
    SyntaxError(`Unexpected token ${secret}`),
    Error("__proto__"),
    Error("toString"),
    Error("constructor"),
    "Unsupported report currency",
    { message: "Unsupported report currency" },
    null,
    undefined,
    42,
  ]) {
    const uploadMsg = reportInputMessage(unknown, false)
    const correctionMsg = reportInputMessage(unknown, true)
    expect(uploadMsg).toBe(uploadFallback)
    expect(correctionMsg).toBe(correctionFallback)
    expect(uploadMsg).not.toContain(secret)
    expect(correctionMsg).not.toContain(secret)
  }
})
