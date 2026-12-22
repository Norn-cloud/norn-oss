import { Agg, E, Norn, T } from "@norn/authoring/v2"

export const reconciliation = Norn.domain({
  namespace: "report_reconciliation",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "report_reconciliation.access",
})

const Ref = T.text({ maxBytes: 120 })
const Digest = T.text({ maxBytes: 71 })
const Minor = T.int({ lo: 0, hi: 1000000000000 })
const SignedMinor = T.int({ lo: -1000000000000, hi: 1000000000000 })
const Page = T.int({ lo: 1, hi: 999999 })
const Line = T.int({ lo: 1, hi: 999999 })
const Revision = T.int({ lo: 1, hi: 1000000 })
const ReviewPrincipal = T.text({ maxBytes: 256 })
const DuplicatePair = T.record({ page: Page, line: Line, duplicate_page: Page, duplicate_line: Line })
const RowLocation = T.record({ page: Page, line: Line })
const PageDigests = T.list(Digest, { maxLen: 100 })
const PageTotals = T.list(Minor, { maxLen: 100 })
const DuplicateLocation = T.record({ duplicate_page: Page, duplicate_line: Line })
const RepeatedPairs = T.list(DuplicatePair, { maxLen: 100 })

export const ReconciliationCase = Norn.object(reconciliation, {
  name: "ReconciliationCase",
  implements: ["core.Process"],
  properties: {
    id: Ref,
    case_ref: Ref,
    revision: Revision,
    currency: T.currency(),
    status: T.enum(["pending", "confirmed", "correction_requested"]),
    opened_by: ReviewPrincipal,
    opened_at: T.instant(),
    decision_by: ReviewPrincipal,
    decision_reason: T.text({ maxBytes: 500 }),
    source_receipt_ref: Ref,
    source_evidence_key: Ref,
    report_schema: Ref,
    receipt_schema: Ref,
    report_digest: Digest,
    receipt_digest: Digest,
    page_digests: PageDigests,
    page_printed_totals_minor: PageTotals,
    repeated_pairs: RepeatedPairs,
    observed_rows: T.int({ lo: 1, hi: 1000000 }),
    page: Page,
    line: Line,
    redacted_source_key: Ref,
    printed_total_minor: Minor,
    repeated_printed_total_minor: T.option(Minor),
    line_total_minor: Minor,
    difference_minor: SignedMinor,
    window_complete: T.bool(),
    repeated_rows: T.int({ lo: 0, hi: 1000000 }),
    outstanding_signal_count: T.int({ lo: 0, hi: 1000000 }),
    duplicate_signal: T.bool(),
    duplicate_page: T.option(Page),
    duplicate_line: T.option(Line),
  },
  unique: [["id"], ["case_ref", "revision"], ["source_receipt_ref"], ["source_evidence_key"], ["report_digest"], ["receipt_digest"]],
  invariants: {
    computed_difference: row => row.difference_minor === row.line_total_minor - row.printed_total_minor,
    bounded_page_evidence: row => E.len(row.page_digests) > 0 && row.page <= E.len(row.page_digests) &&
      E.fold(row.page_digests, true, (valid, digest) => valid && E.len(digest) === 71),
    page_totals_match_summary: row => (E.len(row.page_printed_totals_minor) === 0 && !E.isSome(row.repeated_printed_total_minor)) ||
      (E.len(row.page_printed_totals_minor) === E.len(row.page_digests) &&
       E.fold(row.page_printed_totals_minor, E.int(0), (state, total) => E.if(
         E.eq(state, 0), E.if(total === row.printed_total_minor, 1, 2), state)) === 1 &&
       E.fold(row.page_printed_totals_minor, false, (different, total) => different || total !== row.printed_total_minor) ===
         E.isSome(row.repeated_printed_total_minor) &&
       (!E.isSome(row.repeated_printed_total_minor) ||
         E.fold(row.page_printed_totals_minor, false, (found, total) => found ||
           (total === E.orElse(row.repeated_printed_total_minor, row.printed_total_minor) &&
            total !== row.printed_total_minor)))),
    repeated_pair_count: row => row.repeated_rows === E.len(row.repeated_pairs) &&
      row.repeated_rows < row.observed_rows &&
      E.distinctCount(row.repeated_pairs, ["page", "line"]) + E.len(row.repeated_pairs) <= row.observed_rows,
    repeated_pairs_valid: row => E.fold(
      row.repeated_pairs,
      true,
      (valid, pair) => valid &&
        (pair.duplicate_page > pair.page || (pair.duplicate_page === pair.page && pair.duplicate_line > pair.line)) &&
        pair.duplicate_page <= E.len(row.page_digests),
    ),
    repeated_targets_unique: row => E.distinctCount(row.repeated_pairs, ["duplicate_page", "duplicate_line"]) === E.len(row.repeated_pairs) &&
      E.fold(row.repeated_pairs, E.bool(true), (valid, pair) => valid &&
        !E.hasKey(row.repeated_pairs, E.record(DuplicateLocation, { duplicate_page: pair.page, duplicate_line: pair.line }))),
    repeated_first_location: row => E.fold(row.repeated_pairs, E.int(0), (state, pair) => E.if(
      E.eq(state, 0),
      E.if(
        pair.page === row.page && pair.line === row.line &&
        pair.duplicate_page === E.orElse(row.duplicate_page, row.page) &&
        pair.duplicate_line === E.orElse(row.duplicate_line, row.line),
        1,
        2,
      ),
      state,
    )) === (row.repeated_rows > 0 ? 1 : 0),
    amount_signals_are_reported: row =>
      row.difference_minor === 0 &&
      ((!E.isSome(row.repeated_printed_total_minor) ||
        E.orElse(row.repeated_printed_total_minor, row.printed_total_minor) === row.printed_total_minor) &&
       E.fold(row.page_printed_totals_minor, true, (same, total) => same && total === row.printed_total_minor)) ||
      row.outstanding_signal_count > 0,
    duplicate_signal_from_rows: row => row.duplicate_signal === (row.repeated_rows > 0),
    duplicate_location_matches_signal: row => E.isSome(row.duplicate_page) === row.duplicate_signal &&
      E.isSome(row.duplicate_line) === row.duplicate_signal,
    duplicate_location_is_distinct: row => !row.duplicate_signal ||
      E.orElse(row.duplicate_page, row.page) > row.page ||
      (E.orElse(row.duplicate_page, row.page) === row.page && E.orElse(row.duplicate_line, row.line) > row.line),
  },
})

export const RevisionLink = Norn.object(reconciliation, {
  name: "RevisionLink",
  implements: ["core.Process"],
  properties: {
    id: Ref,
    prior_case_ref: Ref,
    prior_revision: Revision,
    next_case_ref: Ref,
    next_revision: Revision,
    correction_reason: T.text({ maxBytes: 500 }),
    linked_at: T.instant(),
  },
  links: {
    prior: T.link(ReconciliationCase, "one"),
    next: T.link(ReconciliationCase, "one"),
  },
  unique: [["id"], ["prior_case_ref", "next_revision"]],
})

export const MissingEvidence = Norn.refusal(reconciliation, { code: "missing_evidence", status: "invalid" })
export const WrongState = Norn.refusal(reconciliation, { code: "wrong_state", status: "conflict" })
export const NotIndependent = Norn.refusal(reconciliation, { code: "not_independent", status: "permission" })
export const ReconciliationBlocked = Norn.refusal(reconciliation, { code: "reconciliation_blocked", status: "precondition" })
export const MissingReason = Norn.refusal(reconciliation, { code: "missing_reason", status: "invalid" })
export const RevisionMismatch = Norn.refusal(reconciliation, { code: "revision_mismatch", status: "conflict" })
export const StaleCase = Norn.refusal(reconciliation, { code: "stale_case", status: "conflict" })
export const ReusedEvidence = Norn.refusal(reconciliation, { code: "reused_evidence", status: "conflict" })

export const openCase = Norn.action(reconciliation, {
  id: "open_case",
  produces: { report_case: ReconciliationCase },
  input: {
    id: Ref,
    case_ref: Ref,
    currency: T.currency(),
    source_receipt_ref: Ref,
    source_evidence_key: Ref,
    report_schema: Ref,
    receipt_schema: Ref,
    report_digest: Digest,
    receipt_digest: Digest,
    page_digests: PageDigests,
    page_printed_totals_minor: PageTotals,
    repeated_pairs: RepeatedPairs,
    observed_rows: T.int({ lo: 1, hi: 1000000 }),
    page: Page,
    line: Line,
    redacted_source_key: Ref,
    printed_total_minor: Minor,
    repeated_printed_total_minor: T.option(Minor),
    line_total_minor: Minor,
    window_complete: T.bool(),
    repeated_rows: T.int({ lo: 0, hi: 1000000 }),
    outstanding_signal_count: T.int({ lo: 0, hi: 1000000 }),
    duplicate_page: T.option(Page),
    duplicate_line: T.option(Line),
  },
  refusal: [MissingEvidence],
  decide: ctx => {
    const pageDigestsValid = E.fold(ctx.input.page_digests, true, (valid, digest) =>
      valid && E.len(digest) === 71)
    const repeatedPairsValid = E.fold(
      ctx.input.repeated_pairs,
      true,
      (valid, pair) => valid &&
        (pair.duplicate_page > pair.page || (pair.duplicate_page === pair.page && pair.duplicate_line > pair.line)) &&
        pair.duplicate_page <= E.len(ctx.input.page_digests),
    )
    const uniqueTargets = E.distinctCount(ctx.input.repeated_pairs, ["duplicate_page", "duplicate_line"]) === E.len(ctx.input.repeated_pairs) &&
      E.fold(ctx.input.repeated_pairs, E.bool(true), (valid, pair) => valid &&
        !E.hasKey(ctx.input.repeated_pairs, E.record(DuplicateLocation, { duplicate_page: pair.page, duplicate_line: pair.line })))
    const distinctFirstLocations = E.distinctCount(ctx.input.repeated_pairs, ["page", "line"])
    const pagePrintedFirstMatch = E.fold(ctx.input.page_printed_totals_minor, E.int(0), (state, total) => E.if(
      E.eq(state, 0), E.if(total === ctx.input.printed_total_minor, 1, 2), state))
    const pagePrintedVaries = E.fold(ctx.input.page_printed_totals_minor, false, (different, total) =>
      different || total !== ctx.input.printed_total_minor)
    const pagePrintedRepeatFound = E.fold(ctx.input.page_printed_totals_minor, false, (found, total) =>
      found || (total === E.orElse(ctx.input.repeated_printed_total_minor, ctx.input.printed_total_minor) &&
        total !== ctx.input.printed_total_minor))
    const firstPairMatch = E.fold(ctx.input.repeated_pairs, E.int(0), (state, pair) => E.if(
      E.eq(state, 0),
      E.if(
        pair.page === ctx.input.page && pair.line === ctx.input.line &&
        pair.duplicate_page === E.orElse(ctx.input.duplicate_page, ctx.input.page) &&
        pair.duplicate_line === E.orElse(ctx.input.duplicate_line, ctx.input.line),
        1,
        2,
      ),
      state,
    ))
    return {
      refuse: [
      Norn.refuseIf(
        E.eq(E.len(E.trim(ctx.input.id)), 0) ||
        E.eq(E.len(E.trim(ctx.input.case_ref)), 0) ||
        E.eq(E.len(E.trim(ctx.input.source_receipt_ref)), 0) ||
        E.eq(E.len(E.trim(ctx.input.source_evidence_key)), 0) ||
        E.eq(E.len(E.trim(ctx.input.report_schema)), 0) ||
        E.eq(E.len(E.trim(ctx.input.receipt_schema)), 0) ||
        E.eq(E.len(E.trim(ctx.input.redacted_source_key)), 0) ||
        E.len(ctx.input.report_digest) !== 71 ||
        E.len(ctx.input.receipt_digest) !== 71,
        MissingEvidence,
      ),
      Norn.refuseIf(
        !ctx.input.window_complete ||
        E.isSome(ctx.input.duplicate_page) !== (ctx.input.repeated_rows > 0) ||
        E.isSome(ctx.input.duplicate_line) !== (ctx.input.repeated_rows > 0) ||
        (ctx.input.repeated_rows > 0 &&
          !(E.orElse(ctx.input.duplicate_page, ctx.input.page) > ctx.input.page ||
            (E.orElse(ctx.input.duplicate_page, ctx.input.page) === ctx.input.page &&
             E.orElse(ctx.input.duplicate_line, ctx.input.line) > ctx.input.line))),
        MissingEvidence,
      ),
      Norn.refuseIf(
        (ctx.input.line_total_minor !== ctx.input.printed_total_minor ||
          (E.isSome(ctx.input.repeated_printed_total_minor) &&
            E.orElse(ctx.input.repeated_printed_total_minor, ctx.input.printed_total_minor) !== ctx.input.printed_total_minor) ||
          pagePrintedVaries) &&
        ctx.input.outstanding_signal_count === 0,
        MissingEvidence,
      ),
      Norn.refuseIf(
        E.len(ctx.input.page_digests) === 0 || !pageDigestsValid || ctx.input.page > E.len(ctx.input.page_digests),
        MissingEvidence,
      ),
      Norn.refuseIf(
        E.len(ctx.input.page_printed_totals_minor) === 0
          ? E.isSome(ctx.input.repeated_printed_total_minor)
          : (E.len(ctx.input.page_printed_totals_minor) !== E.len(ctx.input.page_digests) ||
             pagePrintedFirstMatch !== 1 || pagePrintedVaries !== E.isSome(ctx.input.repeated_printed_total_minor) ||
             (E.isSome(ctx.input.repeated_printed_total_minor) && !pagePrintedRepeatFound)),
        MissingEvidence,
      ),
      Norn.refuseIf(
        ctx.input.repeated_rows !== E.len(ctx.input.repeated_pairs) ||
        ctx.input.repeated_rows >= ctx.input.observed_rows ||
        firstPairMatch !== (ctx.input.repeated_rows > 0 ? 1 : 0),
        MissingEvidence,
      ),
      Norn.refuseIf(!repeatedPairsValid, MissingEvidence),
      Norn.refuseIf(!uniqueTargets, MissingEvidence),
      Norn.refuseIf(distinctFirstLocations + E.len(ctx.input.repeated_pairs) > ctx.input.observed_rows, MissingEvidence),
    ],
    write: { report_case: {
      id: ctx.input.id,
      case_ref: ctx.input.case_ref,
      revision: 1,
      currency: ctx.input.currency,
      status: "pending",
      opened_by: ctx.actor.id,
      opened_at: ctx.now,
      decision_by: "",
      decision_reason: "",
      source_receipt_ref: ctx.input.source_receipt_ref,
      source_evidence_key: ctx.input.source_evidence_key,
      report_schema: ctx.input.report_schema,
      receipt_schema: ctx.input.receipt_schema,
      report_digest: ctx.input.report_digest,
      receipt_digest: ctx.input.receipt_digest,
      page_digests: ctx.input.page_digests,
      page_printed_totals_minor: ctx.input.page_printed_totals_minor,
      repeated_pairs: ctx.input.repeated_pairs,
      observed_rows: ctx.input.observed_rows,
      page: ctx.input.page,
      line: ctx.input.line,
      redacted_source_key: ctx.input.redacted_source_key,
      printed_total_minor: ctx.input.printed_total_minor,
      repeated_printed_total_minor: ctx.input.repeated_printed_total_minor,
      line_total_minor: ctx.input.line_total_minor,
      window_complete: ctx.input.window_complete,
      repeated_rows: ctx.input.repeated_rows,
      outstanding_signal_count: ctx.input.outstanding_signal_count,
      duplicate_signal: ctx.input.repeated_rows > 0,
      duplicate_page: ctx.input.duplicate_page,
      duplicate_line: ctx.input.duplicate_line,
      difference_minor: ctx.input.line_total_minor - ctx.input.printed_total_minor,
    } },
  }
  },
})

export const decideCase = Norn.action(reconciliation, {
  id: "decide_case",
  pins: { report_case: ReconciliationCase },
  input: {
    expected_id: Ref,
    expected_revision: Revision,
    expected_report_digest: Digest,
    decision: T.enum(["confirmed", "correction_requested"]),
    reason: T.text({ maxBytes: 500 }),
  },
  refusal: [WrongState, NotIndependent, ReconciliationBlocked, MissingReason, StaleCase],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(
        ctx.report_case.id !== ctx.input.expected_id ||
        ctx.report_case.revision !== ctx.input.expected_revision ||
        ctx.report_case.report_digest !== ctx.input.expected_report_digest,
        StaleCase,
      ),
      Norn.refuseIf(ctx.report_case.status !== "pending", WrongState),
      Norn.refuseIf(ctx.actor.id === ctx.report_case.opened_by, NotIndependent),
      Norn.refuseIf(ctx.input.decision === "confirmed" && (
        !ctx.report_case.window_complete ||
        ctx.report_case.difference_minor !== 0 ||
        ctx.report_case.duplicate_signal ||
        E.fold(ctx.report_case.page_printed_totals_minor, false, (different, total) =>
          different || total !== ctx.report_case.printed_total_minor) ||
        ctx.report_case.outstanding_signal_count !== 0 ||
        (E.isSome(ctx.report_case.repeated_printed_total_minor) &&
          E.orElse(ctx.report_case.repeated_printed_total_minor, -1) !== ctx.report_case.printed_total_minor)
      ), ReconciliationBlocked),
      Norn.refuseIf(ctx.input.decision === "correction_requested" && E.eq(E.len(E.trim(ctx.input.reason)), 0), MissingReason),
    ],
    write: { report_case: {
      status: ctx.input.decision,
      decision_by: ctx.actor.id,
      decision_reason: ctx.input.reason,
    } },
  }),
})

export const submitCorrection = Norn.action(reconciliation, {
  id: "submit_correction",
  pins: { prior_case: ReconciliationCase },
  produces: { revised_case: ReconciliationCase, revision_link: RevisionLink },
  input: {
    id: Ref,
    revision_link_id: Ref,
    currency: T.currency(),
    case_ref: Ref,
    previous_revision: Revision,
    expected_report_digest: Digest,
    source_receipt_ref: Ref,
    source_evidence_key: Ref,
    report_schema: Ref,
    receipt_schema: Ref,
    report_digest: Digest,
    receipt_digest: Digest,
    page_digests: PageDigests,
    page_printed_totals_minor: PageTotals,
    repeated_pairs: RepeatedPairs,
    observed_rows: T.int({ lo: 1, hi: 1000000 }),
    page: Page,
    line: Line,
    redacted_source_key: Ref,
    printed_total_minor: Minor,
    repeated_printed_total_minor: T.option(Minor),
    line_total_minor: Minor,
    window_complete: T.bool(),
    repeated_rows: T.int({ lo: 0, hi: 1000000 }),
    outstanding_signal_count: T.int({ lo: 0, hi: 1000000 }),
    duplicate_page: T.option(Page),
    duplicate_line: T.option(Line),
  },
  refusal: [WrongState, RevisionMismatch, MissingEvidence, StaleCase, ReusedEvidence],
  decide: ctx => {
    const pageDigestsValid = E.fold(ctx.input.page_digests, true, (valid, digest) =>
      valid && E.len(digest) === 71)
    const repeatedPairsValid = E.fold(
      ctx.input.repeated_pairs,
      true,
      (valid, pair) => valid &&
        (pair.duplicate_page > pair.page || (pair.duplicate_page === pair.page && pair.duplicate_line > pair.line)) &&
        pair.duplicate_page <= E.len(ctx.input.page_digests),
    )
    const uniqueTargets = E.distinctCount(ctx.input.repeated_pairs, ["duplicate_page", "duplicate_line"]) === E.len(ctx.input.repeated_pairs) &&
      E.fold(ctx.input.repeated_pairs, E.bool(true), (valid, pair) => valid &&
        !E.hasKey(ctx.input.repeated_pairs, E.record(DuplicateLocation, { duplicate_page: pair.page, duplicate_line: pair.line })))
    const distinctFirstLocations = E.distinctCount(ctx.input.repeated_pairs, ["page", "line"])
    const pagePrintedFirstMatch = E.fold(ctx.input.page_printed_totals_minor, E.int(0), (state, total) => E.if(
      E.eq(state, 0), E.if(total === ctx.input.printed_total_minor, 1, 2), state))
    const pagePrintedVaries = E.fold(ctx.input.page_printed_totals_minor, false, (different, total) =>
      different || total !== ctx.input.printed_total_minor)
    const pagePrintedRepeatFound = E.fold(ctx.input.page_printed_totals_minor, false, (found, total) =>
      found || (total === E.orElse(ctx.input.repeated_printed_total_minor, ctx.input.printed_total_minor) &&
        total !== ctx.input.printed_total_minor))
    const firstPairMatch = E.fold(ctx.input.repeated_pairs, E.int(0), (state, pair) => E.if(
      E.eq(state, 0),
      E.if(
        pair.page === ctx.input.page && pair.line === ctx.input.line &&
        pair.duplicate_page === E.orElse(ctx.input.duplicate_page, ctx.input.page) &&
        pair.duplicate_line === E.orElse(ctx.input.duplicate_line, ctx.input.line),
        1,
        2,
      ),
      state,
    ))
    const stablePositions = E.fold(ctx.input.page_digests, E.int(0), (position, digest) => E.if(
      E.orElse(E.at(ctx.prior_case.page_digests, position), "") === digest,
      position + 1,
      E.if(E.hasKey(ctx.prior_case.page_digests, digest), position, position + 1),
    )) === E.len(ctx.input.page_digests)
    const stableTotals = E.fold(ctx.prior_case.page_printed_totals_minor, E.int(0), (position, total) => E.if(
      E.orElse(E.at(ctx.input.page_printed_totals_minor, position), 0) === total,
      position + 1,
      E.if(E.ne(E.at(ctx.prior_case.page_digests, position), E.at(ctx.input.page_digests, position)), position + 1, position),
    )) === E.len(ctx.prior_case.page_printed_totals_minor)
    const keptRows = E.fold(ctx.prior_case.page_digests, E.int(0), (position, digest) => E.if(
      E.orElse(E.at(ctx.input.page_digests, position), "") === digest, position + 1, position,
    )) === E.len(ctx.prior_case.page_digests)
    const retainedGroups = E.agreeBy(ctx.prior_case.repeated_pairs, ["page", "line"], pair => {
      const copyPage = pair.duplicate_page
      const copyLine = pair.duplicate_line
      const index = copyPage - 1
      return {
        when: E.eq(E.at(ctx.prior_case.page_digests, index), E.at(ctx.input.page_digests, index)),
        value: E.orElse(
          E.lookup(ctx.input.repeated_pairs, E.record(DuplicateLocation, {
            duplicate_page: copyPage, duplicate_line: copyLine,
          }), ["page", "line"]),
          E.record(RowLocation, { page: copyPage, line: copyLine }),
        ),
      }
    })
    const retainedPairs = E.fold(ctx.prior_case.repeated_pairs, E.bool(true), (valid, pair) => {
      const firstIndex = pair.page - 1
      const copyIndex = pair.duplicate_page - 1
      return valid && E.if(
        E.hasKey(ctx.input.repeated_pairs, pair), true,
        E.if(E.ne(E.at(ctx.prior_case.page_digests, firstIndex), E.at(ctx.input.page_digests, firstIndex)), true,
          E.ne(E.at(ctx.prior_case.page_digests, copyIndex), E.at(ctx.input.page_digests, copyIndex))),
      )
    })
    return {
    refuse: [
      Norn.refuseIf(ctx.prior_case.status !== "correction_requested", WrongState),
      Norn.refuseIf(ctx.input.previous_revision !== ctx.prior_case.revision || ctx.prior_case.revision >= 1000000, RevisionMismatch),
      Norn.refuseIf(ctx.input.expected_report_digest !== ctx.prior_case.report_digest, StaleCase),
      Norn.refuseIf(ctx.input.case_ref !== ctx.prior_case.case_ref || ctx.input.currency !== ctx.prior_case.currency, RevisionMismatch),
      Norn.refuseIf(
        E.eq(E.len(E.trim(ctx.input.id)), 0) ||
        E.eq(E.len(E.trim(ctx.input.revision_link_id)), 0) ||
        E.eq(E.len(E.trim(ctx.input.case_ref)), 0) ||
        E.eq(E.len(E.trim(ctx.input.source_receipt_ref)), 0) ||
        E.eq(E.len(E.trim(ctx.input.source_evidence_key)), 0) ||
        E.eq(E.len(E.trim(ctx.input.report_schema)), 0) ||
        E.eq(E.len(E.trim(ctx.input.receipt_schema)), 0) ||
        E.eq(E.len(E.trim(ctx.input.redacted_source_key)), 0) ||
        E.len(ctx.input.report_digest) !== 71 ||
        E.len(ctx.input.receipt_digest) !== 71,
        MissingEvidence,
      ),
      Norn.refuseIf(
        !ctx.input.window_complete ||
        E.isSome(ctx.input.duplicate_page) !== (ctx.input.repeated_rows > 0) ||
        E.isSome(ctx.input.duplicate_line) !== (ctx.input.repeated_rows > 0) ||
        (ctx.input.repeated_rows > 0 &&
          !(E.orElse(ctx.input.duplicate_page, ctx.input.page) > ctx.input.page ||
            (E.orElse(ctx.input.duplicate_page, ctx.input.page) === ctx.input.page &&
             E.orElse(ctx.input.duplicate_line, ctx.input.line) > ctx.input.line))),
        MissingEvidence,
      ),
      Norn.refuseIf(
        (ctx.input.line_total_minor !== ctx.input.printed_total_minor ||
          (E.isSome(ctx.input.repeated_printed_total_minor) &&
            E.orElse(ctx.input.repeated_printed_total_minor, ctx.input.printed_total_minor) !== ctx.input.printed_total_minor) ||
          pagePrintedVaries) &&
        ctx.input.outstanding_signal_count === 0,
        MissingEvidence,
      ),
      Norn.refuseIf(
        E.len(ctx.input.page_digests) === 0 || !pageDigestsValid || ctx.input.page > E.len(ctx.input.page_digests),
        MissingEvidence,
      ),
      Norn.refuseIf(
        E.len(ctx.input.page_printed_totals_minor) === 0
          ? E.isSome(ctx.input.repeated_printed_total_minor)
          : (E.len(ctx.input.page_printed_totals_minor) !== E.len(ctx.input.page_digests) ||
             pagePrintedFirstMatch !== 1 || pagePrintedVaries !== E.isSome(ctx.input.repeated_printed_total_minor) ||
             (E.isSome(ctx.input.repeated_printed_total_minor) && !pagePrintedRepeatFound)),
        MissingEvidence,
      ),
      Norn.refuseIf(
        ctx.input.repeated_rows !== E.len(ctx.input.repeated_pairs) ||
        ctx.input.repeated_rows >= ctx.input.observed_rows ||
        firstPairMatch !== (ctx.input.repeated_rows > 0 ? 1 : 0),
        MissingEvidence,
      ),
      Norn.refuseIf(!repeatedPairsValid, MissingEvidence),
      Norn.refuseIf(!uniqueTargets, MissingEvidence),
      Norn.refuseIf(distinctFirstLocations + E.len(ctx.input.repeated_pairs) > ctx.input.observed_rows, MissingEvidence),
      Norn.refuseIf(
        ctx.input.report_digest === ctx.prior_case.report_digest ||
        ctx.input.source_receipt_ref === ctx.prior_case.source_receipt_ref ||
        ctx.input.source_evidence_key === ctx.prior_case.source_evidence_key ||
        ctx.input.receipt_digest === ctx.prior_case.receipt_digest,
        ReusedEvidence,
      ),
      Norn.refuseIf(
        !ctx.prior_case.window_complete ||
        E.len(ctx.prior_case.page_digests) === 0 ||
        E.len(ctx.prior_case.repeated_pairs) !== ctx.prior_case.repeated_rows ||
        E.len(ctx.input.page_digests) < E.len(ctx.prior_case.page_digests) ||
        E.len(ctx.input.page_printed_totals_minor) < E.len(ctx.prior_case.page_printed_totals_minor),
        MissingEvidence,
      ),
      Norn.refuseIf(E.eq(ctx.prior_case.page_digests, ctx.input.page_digests), ReusedEvidence),
      Norn.refuseIf(!stablePositions, ReusedEvidence),
      Norn.refuseIf(!stableTotals, ReusedEvidence),
      Norn.refuseIf(!retainedPairs, ReusedEvidence),
      Norn.refuseIf(ctx.input.observed_rows < ctx.prior_case.observed_rows && keptRows, ReusedEvidence),
      Norn.refuseIf(!retainedGroups, ReusedEvidence),
    ],
    write: {
      revised_case: {
        id: ctx.input.id,
        case_ref: ctx.input.case_ref,
        revision: ctx.prior_case.revision + 1,
        currency: ctx.input.currency,
        status: "pending",
        opened_by: ctx.actor.id,
        opened_at: ctx.now,
        decision_by: "",
        decision_reason: "",
        source_receipt_ref: ctx.input.source_receipt_ref,
        source_evidence_key: ctx.input.source_evidence_key,
        report_schema: ctx.input.report_schema,
        receipt_schema: ctx.input.receipt_schema,
        report_digest: ctx.input.report_digest,
        receipt_digest: ctx.input.receipt_digest,
        page_digests: ctx.input.page_digests,
        page_printed_totals_minor: ctx.input.page_printed_totals_minor,
        repeated_pairs: ctx.input.repeated_pairs,
        observed_rows: ctx.input.observed_rows,
        page: ctx.input.page,
        line: ctx.input.line,
        redacted_source_key: ctx.input.redacted_source_key,
        printed_total_minor: ctx.input.printed_total_minor,
        repeated_printed_total_minor: ctx.input.repeated_printed_total_minor,
        line_total_minor: ctx.input.line_total_minor,
        window_complete: ctx.input.window_complete,
        repeated_rows: ctx.input.repeated_rows,
        outstanding_signal_count: ctx.input.outstanding_signal_count,
        duplicate_signal: ctx.input.repeated_rows > 0,
        duplicate_page: ctx.input.duplicate_page,
        duplicate_line: ctx.input.duplicate_line,
        difference_minor: ctx.input.line_total_minor - ctx.input.printed_total_minor,
      },
      revision_link: {
        id: ctx.input.revision_link_id,
        prior: ctx.prior_case,
        next: ctx.revised_case,
        prior_case_ref: ctx.prior_case.case_ref,
        prior_revision: ctx.prior_case.revision,
        next_case_ref: ctx.input.case_ref,
        next_revision: ctx.prior_case.revision + 1,
        correction_reason: ctx.prior_case.decision_reason,
        linked_at: ctx.now,
      },
    },
  }
  },
})

export const caseStatus = Norn.view(reconciliation, {
  id: "case_status",
  from: ReconciliationCase,
  groupBy: [
    "id", "case_ref", "revision", "currency", "status", "opened_by", "decision_by", "decision_reason",
    "source_receipt_ref", "source_evidence_key", "report_schema", "receipt_schema", "report_digest", "receipt_digest",
    "observed_rows",
    "page", "line", "redacted_source_key", "printed_total_minor", "repeated_printed_total_minor", "line_total_minor",
    "difference_minor", "window_complete", "repeated_rows", "duplicate_signal", "duplicate_page", "duplicate_line",
    "outstanding_signal_count",
  ],
  select: {
    id: row => row.id,
    case_ref: row => row.case_ref,
    revision: row => row.revision,
    currency: row => row.currency,
    status: row => row.status,
    opened_by: row => row.opened_by,
    decision_by: row => row.decision_by,
    decision_reason: row => row.decision_reason,
    source_receipt_ref: row => row.source_receipt_ref,
    source_evidence_key: row => row.source_evidence_key,
    report_schema: row => row.report_schema,
    receipt_schema: row => row.receipt_schema,
    report_digest: row => row.report_digest,
    receipt_digest: row => row.receipt_digest,
    observed_rows: row => row.observed_rows,
    page: row => row.page,
    line: row => row.line,
    redacted_source_key: row => row.redacted_source_key,
    printed_total_minor: row => row.printed_total_minor,
    repeated_printed_total_minor: row => row.repeated_printed_total_minor,
    line_total_minor: row => row.line_total_minor,
    difference_minor: row => row.difference_minor,
    window_complete: row => row.window_complete,
    repeated_rows: row => row.repeated_rows,
    duplicate_signal: row => row.duplicate_signal,
    duplicate_page: row => row.duplicate_page,
    duplicate_line: row => row.duplicate_line,
    outstanding_signal_count: row => row.outstanding_signal_count,
  },
  orderBy: [{ column: "case_ref", direction: "asc" }, { column: "revision", direction: "desc" }],
  limit: { default: 100, max: 500 },
  access: "report_reconciliation.access",
})

export const revisionsByStatus = Norn.view(reconciliation, {
  id: "revisions_by_status",
  from: ReconciliationCase,
  groupBy: ["status"],
  select: { status: row => row.status, revisions: Agg.count() },
  orderBy: [{ column: "status", direction: "asc" }],
  limit: { default: 10, max: 24 },
  access: "report_reconciliation.access",
})

export const access = Norn.access(reconciliation, {
  id: "access",
  grants: {
    report_reconciliation_opener: ["report_reconciliation.open_case", "report_reconciliation.submit_correction"],
    report_reconciliation_reviewer: ["report_reconciliation.decide_case"],
  },
  separationOfDuties: [
    { kind: "independentActor", action: decideCase, resource: ReconciliationCase, binding: "report_case", actorFields: ["opened_by"] },
  ],
})

export const reconciliationLabels = Norn.lexicon(reconciliation, {
  id: "arabic",
  title: "Arabic labels",
  requiredLocales: ["ar"],
  reviewStatus: "needs_review",
  entries: [
    { target: { kind: "action", actionId: "report_reconciliation.decide_case" }, label: { ar: "البت في الحالة" } },
    { target: { kind: "action", actionId: "report_reconciliation.open_case" }, label: { ar: "فتح حالة" } },
    { target: { kind: "action", actionId: "report_reconciliation.submit_correction" }, label: { ar: "إرسال تصحيح" } },
    { target: { kind: "enumValue", objectType: "report_reconciliation.ReconciliationCase", property: "status", value: "confirmed" }, label: { ar: "مؤكدة" } },
    { target: { kind: "enumValue", objectType: "report_reconciliation.ReconciliationCase", property: "status", value: "correction_requested" }, label: { ar: "طُلب تصحيحها" } },
    { target: { kind: "enumValue", objectType: "report_reconciliation.ReconciliationCase", property: "status", value: "pending" }, label: { ar: "قيد المراجعة" } },
    { target: { kind: "objectType", objectType: "report_reconciliation.ReconciliationCase" }, label: { ar: "حالة تسوية" }, plural: { ar: { other: "حالات التسوية" } } },
    { target: { kind: "objectType", objectType: "report_reconciliation.RevisionLink" }, label: { ar: "رابط مراجعة" }, plural: { ar: { other: "روابط المراجعات" } } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "case_ref" }, label: { ar: "مرجع الحالة" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "currency" }, label: { ar: "العملة" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "decision_by" }, label: { ar: "صاحب القرار" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "decision_reason" }, label: { ar: "سبب القرار" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "difference_minor" }, label: { ar: "الفرق" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "duplicate_line" }, label: { ar: "السطر المكرر" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "duplicate_page" }, label: { ar: "الصفحة المكررة" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "duplicate_signal" }, label: { ar: "مؤشر التكرار" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "id" }, label: { ar: "المعرّف" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "line" }, label: { ar: "السطر" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "line_total_minor" }, label: { ar: "إجمالي السطور" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "observed_rows" }, label: { ar: "الصفوف المرصودة" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "opened_at" }, label: { ar: "وقت الفتح" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "opened_by" }, label: { ar: "فتحها" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "outstanding_signal_count" }, label: { ar: "عدد المؤشرات المعلّقة" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "page" }, label: { ar: "الصفحة" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "page_digests" }, label: { ar: "بصمات الصفحات" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "page_printed_totals_minor" }, label: { ar: "الإجماليات المطبوعة للصفحات" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "printed_total_minor" }, label: { ar: "الإجمالي المطبوع" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "receipt_digest" }, label: { ar: "بصمة الإيصال" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "receipt_schema" }, label: { ar: "صيغة الإيصال" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "redacted_source_key" }, label: { ar: "مفتاح المصدر المحجوب" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "repeated_pairs" }, label: { ar: "الأزواج المكررة" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "repeated_printed_total_minor" }, label: { ar: "الإجمالي المطبوع المكرر" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "repeated_rows" }, label: { ar: "الصفوف المكررة" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "report_digest" }, label: { ar: "بصمة التقرير" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "report_schema" }, label: { ar: "صيغة التقرير" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "revision" }, label: { ar: "المراجعة" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "source_evidence_key" }, label: { ar: "مفتاح دليل المصدر" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "source_receipt_ref" }, label: { ar: "مرجع إيصال المصدر" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "status" }, label: { ar: "الحالة" } },
    { target: { kind: "property", objectType: "report_reconciliation.ReconciliationCase", property: "window_complete" }, label: { ar: "اكتمال الفترة" } },
    { target: { kind: "property", objectType: "report_reconciliation.RevisionLink", property: "correction_reason" }, label: { ar: "سبب التصحيح" } },
    { target: { kind: "property", objectType: "report_reconciliation.RevisionLink", property: "id" }, label: { ar: "المعرّف" } },
    { target: { kind: "property", objectType: "report_reconciliation.RevisionLink", property: "linked_at" }, label: { ar: "وقت الربط" } },
    { target: { kind: "property", objectType: "report_reconciliation.RevisionLink", property: "next" }, label: { ar: "الحالة اللاحقة" } },
    { target: { kind: "property", objectType: "report_reconciliation.RevisionLink", property: "next_case_ref" }, label: { ar: "مرجع الحالة اللاحقة" } },
    { target: { kind: "property", objectType: "report_reconciliation.RevisionLink", property: "next_revision" }, label: { ar: "المراجعة اللاحقة" } },
    { target: { kind: "property", objectType: "report_reconciliation.RevisionLink", property: "prior" }, label: { ar: "الحالة السابقة" } },
    { target: { kind: "property", objectType: "report_reconciliation.RevisionLink", property: "prior_case_ref" }, label: { ar: "مرجع الحالة السابقة" } },
    { target: { kind: "property", objectType: "report_reconciliation.RevisionLink", property: "prior_revision" }, label: { ar: "المراجعة السابقة" } },
  ],
})
