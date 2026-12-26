import { Effect, Option, Result, Schema } from "effect"
import type { Refusal } from "../v2/hooks.ts"
import type { NornTransport } from "./http.ts"
import { clientRefusal, decodeRefusal, field } from "./wire.ts"

const Fact = Schema.Struct({ objectType: Schema.String, key: Schema.String, version: Schema.Natural })
const Finding = Schema.Union([
  Schema.Literals(["invalidMapping", "invalidEvidence", "contradictoryEvidence", "unavailable", "invalidInput", "insufficientEvidence", "approvalRequired", "staleEvidence", "replay"]),
  Schema.Struct({ missing: Schema.String }),
  Schema.Struct({ ambiguous: Schema.String }),
  Schema.Struct({ contradiction: Schema.Struct({ code: Schema.String }) }),
])
const Claim = Schema.Struct({
  claimId: Schema.String,
  subjectType: Schema.String,
  subjectId: Schema.String,
  predicate: Schema.String,
  value: Schema.Unknown,
  occurredOn: Schema.String,
  recordedAt: Schema.String,
  evidenceDigest: Schema.String,
  sourceRef: Schema.Struct({ system: Schema.String, record: Schema.String }),
  confidenceBps: Schema.Natural,
})
const Proposal = Schema.Struct({
  actionId: Schema.String,
  actionVersion: Schema.String,
  subjectType: Schema.String,
  subjectId: Schema.String,
  scope: Schema.Record(Schema.String, Schema.String),
  markings: Schema.Array(Schema.String),
  input: Schema.Unknown,
  facts: Schema.Record(Schema.String, Fact),
  history: Schema.Struct({ claims: Schema.optional(Schema.Array(Claim)), edges: Schema.optional(Schema.Array(Schema.Unknown)) }),
  confirmed: Schema.Record(Schema.String, Schema.String),
  frontier: Schema.Struct({ needsReviewCount: Schema.Natural }),
  finding: Schema.NullOr(Finding),
  result: Schema.optional(Schema.Record(Schema.String, Schema.Record(Schema.String, Schema.Unknown))),
  notRevealed: Schema.optional(Schema.Record(Schema.String, Schema.Array(Schema.String))),
  acceptance: Schema.NullOr(Schema.String),
})
const Answer = Schema.Struct({ ok: Schema.Literal(true), definitionsVersion: Schema.Natural, evidence: Fact, proposal: Proposal })
const Protected = Schema.Struct({
  ok: Schema.Literal(true),
  definitionsVersion: Schema.Natural,
  evidence: Fact,
  protected: Schema.Struct({ property: Schema.String, opened: Schema.Boolean }),
  finding: Schema.NullOr(Schema.Literal("replay")),
  acceptance: Schema.NullOr(Schema.String),
})
type Blocked = { readonly ok: false; readonly finding: typeof Finding.Type; readonly message?: string } | { readonly ok: false; readonly refusal: Refusal }
type Reviewed = typeof Answer.Type
export type ProtectedReview = typeof Protected.Type & { readonly actionId: string }
export type OpenedReview = Reviewed | Blocked
export type ReviewAnswer = OpenedReview | ProtectedReview

export type ReviewedClaim = typeof Claim.Type

export function historyFor(answer: Reviewed, predicate: string): readonly ReviewedClaim[] {
  return (answer.proposal.history.claims ?? []).filter(claim => claim.predicate === predicate)
}

export function confirmedFacts(answers: readonly Reviewed[], predicate: string):
  | { readonly ok: true; readonly facts: readonly ReviewedClaim[] }
  | { readonly ok: false; readonly finding: { readonly ambiguous: string } } {
  const events = new Map<string, ReviewedClaim | undefined>()
  for (const answer of answers) {
    const { scope, subjectType, subjectId, confirmed, finding } = answer.proposal
    const key = JSON.stringify([Object.entries(scope).sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0), subjectType, subjectId])
    const id = field(confirmed, predicate)
    const claim = finding === null || finding === "replay"
      ? historyFor(answer, predicate).find(row => row.claimId === id)
      : undefined
    if (events.has(key) && JSON.stringify(events.get(key)) !== JSON.stringify(claim)) {
      return { ok: false, finding: { ambiguous: predicate } }
    }
    events.set(key, claim)
  }
  return { ok: true, facts: [...events.values()].filter(row => row !== undefined) }
}

function requested(
  verb: "review" | "open-review",
  transport: NornTransport,
  action: { readonly actionId: string; readonly reviewSubject?: string },
  key: string,
  version: number,
  definitionsVersion: number,
): Promise<ReviewAnswer> {
  return Effect.runPromise(Effect.gen(function* (): Effect.fn.Return<ReviewAnswer> {
    const objectType = action.reviewSubject
    if (!objectType || !transport.review || !key.trim() || !Number.isSafeInteger(version) || version < 1 || !Number.isSafeInteger(definitionsVersion) || definitionsVersion < 1) {
      return { ok: false, refusal: clientRefusal("review.invalid", "A review action, evidence key and positive version pins are required.", "invalid", false) }
    }
    const request = transport.review
    const response = yield* Effect.result(Effect.tryPromise(() => request(action.actionId, { definitionsVersion, evidence: { objectType, key, version } }, verb)))
    if (Result.isFailure(response)) return { ok: false, refusal: clientRefusal("transport.unreachable", "Evidence review failed.", "internal", true) }
    const raw = response.success
    if (field(raw, "ok") === false) {
      const finding = Schema.decodeUnknownOption(Finding)(field(raw, "finding"))
      if (Option.isSome(finding)) return { ok: false, finding: finding.value }
      return { ok: false, refusal: decodeRefusal(field(raw, "refusal")) }
    }
    const hidden = verb === "review" ? Schema.decodeUnknownOption(Protected)(raw) : Option.none()
    if (Option.isSome(hidden)) {
      const { evidence } = hidden.value
      if (hidden.value.definitionsVersion === definitionsVersion && evidence.objectType === objectType &&
        evidence.key === key && evidence.version === version) return { ...hidden.value, actionId: action.actionId }
    }
    const decoded = Schema.decodeUnknownOption(Answer)(raw)
    if (Option.isSome(decoded)) {
      const answer = decoded.value
      const { claims = [] } = answer.proposal.history
      const confirmations = Object.entries(answer.proposal.confirmed)
      if (claims.every(c => c.confidenceBps <= 10000 && c.subjectType === objectType && c.subjectId === key) &&
        (confirmations.length === 0 || ((answer.proposal.finding === null || answer.proposal.finding === "replay") && confirmations.every(([predicate, id]) =>
          claims.filter(c => c.predicate === predicate && c.claimId === id).length === 1))) &&
        answer.definitionsVersion === definitionsVersion && answer.evidence.objectType === objectType && answer.evidence.key === key &&
        answer.evidence.version === version && answer.proposal.subjectType === objectType && answer.proposal.subjectId === key &&
        answer.proposal.actionId === action.actionId && answer.proposal.frontier.needsReviewCount === 1) return answer
    }
    return { ok: false, refusal: clientRefusal("review.mismatch", "The review does not match the requested action and evidence.", "internal", false) }
  }))
}

export function reviewEvidence(
  transport: NornTransport,
  action: { readonly actionId: string; readonly reviewSubject?: string },
  key: string,
  version: number,
  definitionsVersion: number,
): Promise<ReviewAnswer> {
  return requested("review", transport, action, key, version, definitionsVersion)
}

export async function openReview(
  transport: NornTransport,
  action: { readonly actionId: string; readonly reviewSubject?: string },
  key: string,
  version: number,
  definitionsVersion: number,
): Promise<OpenedReview> {
  const answer = await requested("open-review", transport, action, key, version, definitionsVersion)
  return "protected" in answer
    ? { ok: false, refusal: clientRefusal("review.mismatch", "The review does not match the requested action and evidence.", "internal", false) }
    : answer
}

export type ReviewCommit = { readonly ok: true; readonly receiptHash: string } | Blocked

export function acceptReview(transport: NornTransport, answer: ReviewAnswer): Promise<ReviewCommit> {
  return Effect.runPromise(Effect.gen(function* (): Effect.fn.Return<ReviewCommit> {
    if (!answer.ok) return answer
    const { definitionsVersion, evidence } = answer
    const { actionId, finding: found, acceptance } = "protected" in answer ? answer : answer.proposal
    const request = transport.review
    if (!request || found !== null || !acceptance) {
      return { ok: false, refusal: clientRefusal("review.blocked", "Only a current passing proposal can be accepted.", "precondition", false) }
    }
    const result = yield* Effect.result(Effect.tryPromise(() => request(actionId,
      { definitionsVersion, evidence, acceptance }, "accept-review")))
    if (Result.isFailure(result)) return { ok: false, refusal: clientRefusal("transport.unreachable", "Check the review status before retrying.", "internal", true) }
    const raw = result.success
    const receiptHash = field(raw, "receiptHash")
    if (field(raw, "ok") === true && typeof receiptHash === "string" && receiptHash.length > 0) return { ok: true, receiptHash }
    const finding = Schema.decodeUnknownOption(Finding)(field(raw, "finding"))
    const message = field(raw, "message")
    if (Option.isSome(finding)) return { ok: false, finding: finding.value, ...(typeof message === "string" ? { message } : {}) }
    return { ok: false, refusal: decodeRefusal(field(raw, "refusal")) }
  }))
}
