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
const Principal = T.text({ maxBytes: 256 })
const DuplicatePair = T.record({ page: Page, line: Line, duplicate_page: Page, duplicate_line: Line })
const RowLocation = T.record({ page: Page, line: Line })
const PageDigests = T.list(Digest, { maxLen: 100 })
const PageTotals = T.list(Minor, { maxLen: 100 })
const PageIndex = T.int({ lo: 0, hi: 100 })
const PageAt = T.record({ index: PageIndex, digest: Digest })
const PageTotal = T.record({ index: PageIndex, total: Minor })
const PairEvidence = T.record({ index: PageIndex, first: Digest, repeated: Digest })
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
    opened_by: Principal,
    opened_at: T.instant(),
    decision_by: Principal,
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
      E.fold(
        row.repeated_pairs,
        E.int(0),
        (distinct, pair) => distinct + (E.fold(
          row.repeated_pairs,
          true,
          (earliest, candidate) => earliest && (
            candidate.page !== pair.page ||
            candidate.line !== pair.line ||
            candidate.duplicate_page > pair.duplicate_page ||
            (candidate.duplicate_page === pair.duplicate_page && candidate.duplicate_line >= pair.duplicate_line)
          ),
        ) ? 1 : 0),
      ) + E.len(row.repeated_pairs) <= row.observed_rows,
    repeated_pairs_valid: row => E.fold(
      row.repeated_pairs,
      true,
      (valid, pair) => valid &&
        (pair.duplicate_page > pair.page || (pair.duplicate_page === pair.page && pair.duplicate_line > pair.line)) &&
        pair.duplicate_page <= E.len(row.page_digests),
    ),
    repeated_targets_unique: row => E.fold(row.repeated_pairs, E.bool(true), (valid, pair) => valid &&
      E.fold(row.repeated_pairs, E.int(0), (count, candidate) =>
        count + ((candidate.duplicate_page === pair.page && candidate.duplicate_line === pair.line) ||
          (candidate.duplicate_page === pair.duplicate_page && candidate.duplicate_line === pair.duplicate_line) ? 1 : 0)) === 1,
    ),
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
    const uniqueTargets = E.fold(ctx.input.repeated_pairs, E.bool(true), (valid, pair) => valid &&
      E.fold(ctx.input.repeated_pairs, E.int(0), (count, candidate) =>
        count + ((candidate.duplicate_page === pair.page && candidate.duplicate_line === pair.line) ||
          (candidate.duplicate_page === pair.duplicate_page && candidate.duplicate_line === pair.duplicate_line) ? 1 : 0)) === 1,
    )
    const distinctFirstLocations = E.fold(
      ctx.input.repeated_pairs,
      E.int(0),
      (distinct, pair) => distinct + (E.fold(
        ctx.input.repeated_pairs,
        true,
        (earliest, candidate) => earliest && (
          candidate.page !== pair.page ||
          candidate.line !== pair.line ||
          candidate.duplicate_page > pair.duplicate_page ||
          (candidate.duplicate_page === pair.duplicate_page && candidate.duplicate_line >= pair.duplicate_line)
        ),
      ) ? 1 : 0),
    )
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
    const uniqueTargets = E.fold(ctx.input.repeated_pairs, E.bool(true), (valid, pair) => valid &&
      E.fold(ctx.input.repeated_pairs, E.int(0), (count, candidate) =>
        count + ((candidate.duplicate_page === pair.page && candidate.duplicate_line === pair.line) ||
          (candidate.duplicate_page === pair.duplicate_page && candidate.duplicate_line === pair.duplicate_line) ? 1 : 0)) === 1,
    )
    const distinctFirstLocations = E.fold(
      ctx.input.repeated_pairs,
      E.int(0),
      (distinct, pair) => distinct + (E.fold(
        ctx.input.repeated_pairs,
        true,
        (earliest, candidate) => earliest && (
          candidate.page !== pair.page ||
          candidate.line !== pair.line ||
          candidate.duplicate_page > pair.duplicate_page ||
          (candidate.duplicate_page === pair.duplicate_page && candidate.duplicate_line >= pair.duplicate_line)
        ),
      ) ? 1 : 0),
    )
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
    const emptyTotal = E.record(PageTotal, { index: 0, total: 0 })
    const emptyPage = E.record(PageAt, { index: 0, digest: "" })
    const emptyPair = E.record(PairEvidence, { index: 0, first: "", repeated: "" })
    const stablePositions = E.fold(ctx.input.page_digests, E.int(0), (position, digest) => E.if(
      E.eq(
        E.fold(ctx.prior_case.page_digests, emptyPage, (cursor, prior) => E.record(PageAt, {
          index: E.min(cursor.index + 1, position + 1), digest: cursor.index === position ? prior : cursor.digest,
        })),
        E.record(PageAt, { index: position + 1, digest: digest }),
      ),
      position + 1,
      E.if(E.fold(ctx.prior_case.page_digests, E.bool(true), (fresh, prior) => fresh && prior !== digest),
        position + 1, position),
    )) === E.len(ctx.input.page_digests)
    const stableTotals = E.fold(ctx.prior_case.page_printed_totals_minor, E.int(0), (position, total) => E.if(
      E.eq(
        E.fold(ctx.input.page_printed_totals_minor, emptyTotal, (cursor, amount) => E.record(PageTotal, {
          index: E.min(cursor.index + 1, position + 1), total: cursor.index === position ? amount : cursor.total,
        })),
        E.record(PageTotal, { index: position + 1, total: total }),
      ),
      position + 1,
      E.if(E.ne(
        E.fold(ctx.prior_case.page_digests, emptyPage, (cursor, prior) => E.record(PageAt, {
          index: E.min(cursor.index + 1, position + 1), digest: cursor.index === position ? prior : cursor.digest,
        })),
        E.fold(ctx.input.page_digests, emptyPage, (cursor, incoming) => E.record(PageAt, {
          index: E.min(cursor.index + 1, position + 1), digest: cursor.index === position ? incoming : cursor.digest,
        })),
      ), position + 1, position),
    )) === E.len(ctx.prior_case.page_printed_totals_minor)
    const keptRows = E.fold(ctx.prior_case.page_digests, E.int(0), (position, digest) => E.if(
      E.eq(
        E.fold(ctx.input.page_digests, emptyPage, (cursor, incoming) => E.record(PageAt, {
          index: E.min(cursor.index + 1, position + 1), digest: cursor.index === position ? incoming : cursor.digest,
        })),
        E.record(PageAt, { index: position + 1, digest: digest }),
      ), position + 1, position,
    )) === E.len(ctx.prior_case.page_digests)
    const retainedGroups = E.fold(ctx.prior_case.repeated_pairs, E.bool(true), (valid, left) => valid && E.if(
      E.fold(ctx.prior_case.repeated_pairs, E.bool(false), (linked, right) => linked || (
        left.page === right.page && left.line === right.line &&
        (left.duplicate_page < right.duplicate_page ||
          (left.duplicate_page === right.duplicate_page && left.duplicate_line < right.duplicate_line))
      )),
      E.if(
        E.ne(
          E.fold(ctx.prior_case.page_digests, emptyPage, (cursor, digest) => E.record(PageAt, {
            index: E.min(cursor.index + 1, left.duplicate_page), digest: cursor.index + 1 === left.duplicate_page ? digest : cursor.digest,
          })),
          E.fold(ctx.input.page_digests, emptyPage, (cursor, digest) => E.record(PageAt, {
            index: E.min(cursor.index + 1, left.duplicate_page), digest: cursor.index + 1 === left.duplicate_page ? digest : cursor.digest,
          })),
        ),
        true,
        E.fold(ctx.prior_case.repeated_pairs, E.bool(true), (together, right) => together && E.if(
          left.page === right.page && left.line === right.line &&
          (left.duplicate_page < right.duplicate_page ||
            (left.duplicate_page === right.duplicate_page && left.duplicate_line < right.duplicate_line)),
          E.ne(
            E.fold(ctx.prior_case.page_digests, emptyPage, (cursor, digest) => E.record(PageAt, {
              index: E.min(cursor.index + 1, right.duplicate_page), digest: cursor.index + 1 === right.duplicate_page ? digest : cursor.digest,
            })),
            E.fold(ctx.input.page_digests, emptyPage, (cursor, digest) => E.record(PageAt, {
              index: E.min(cursor.index + 1, right.duplicate_page), digest: cursor.index + 1 === right.duplicate_page ? digest : cursor.digest,
            })),
          ) || E.eq(
            E.fold(ctx.input.repeated_pairs, E.record(RowLocation, { page: left.duplicate_page, line: left.duplicate_line }), (root, candidate) =>
              E.if(candidate.duplicate_page === left.duplicate_page && candidate.duplicate_line === left.duplicate_line,
                E.record(RowLocation, { page: candidate.page, line: candidate.line }), root)),
            E.fold(ctx.input.repeated_pairs, E.record(RowLocation, { page: right.duplicate_page, line: right.duplicate_line }), (root, candidate) =>
              E.if(candidate.duplicate_page === right.duplicate_page && candidate.duplicate_line === right.duplicate_line,
                E.record(RowLocation, { page: candidate.page, line: candidate.line }), root)),
          ),
          true,
        )),
      ),
      true,
    ))
    const retainedPairs = E.fold(ctx.prior_case.repeated_pairs, E.bool(true), (valid, pair) => valid && (
      E.fold(ctx.input.repeated_pairs, E.bool(false), (seen, candidate) => seen || E.eq(pair, candidate)) ||
      E.ne(
        E.fold(ctx.prior_case.page_digests, emptyPair, (cursor, digest) => E.record(PairEvidence, {
          index: E.min(cursor.index + 1, pair.duplicate_page),
          first: cursor.index + 1 === pair.page ? digest : cursor.first,
          repeated: cursor.index + 1 === pair.duplicate_page ? digest : cursor.repeated,
        })),
        E.fold(ctx.input.page_digests, emptyPair, (cursor, digest) => E.record(PairEvidence, {
          index: E.min(cursor.index + 1, pair.duplicate_page),
          first: cursor.index + 1 === pair.page ? digest : cursor.first,
          repeated: cursor.index + 1 === pair.duplicate_page ? digest : cursor.repeated,
        })),
      )
    ))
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
