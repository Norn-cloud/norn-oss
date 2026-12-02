import { GAP_PROPOSAL_TYPE } from "./Capabilities.ts"
import { DecodeError, bool, int, list, obj, oneOf, receipt, recordOf, str, text, type Clause, type Json, type ReceiptRef } from "./Read.ts"

export const PROPOSALS_UNAVAILABLE = "This cell doesn't serve gap proposals yet."

export const PROPOSAL_STATUSES = ["draft", "submitted", "admitted", "refused", "ratified", "withdrawn"] as const
export type ProposalStatus = (typeof PROPOSAL_STATUSES)[number]

export const REPLAY_OUTCOMES = ["allowed", "refused", "would_block", "waived"] as const
export type ReplayOutcome = (typeof REPLAY_OUTCOMES)[number]

export interface ReplayCase {
  readonly caseId: string
  readonly episodeId: string
  readonly label: string
  readonly protected: boolean
  readonly supersededByRuling: boolean
  readonly beforeOutcome: ReplayOutcome
  readonly afterOutcome: ReplayOutcome
  readonly flipped: boolean
  readonly detail: string | null
}

export interface ProposalReplay {
  readonly evalSetId: string
  readonly evalSetName: string
  readonly evalSetVersion: number
  readonly definitionPin: string
  readonly replayedAtMs: number
  readonly totalCases: number
  readonly flippedCount: number
  readonly protectedFlippedCount: number
  readonly admissionStatus: "admitted" | "refused"
  readonly refusalReason: string | null
  readonly cases: readonly ReplayCase[]
}

export interface ProposalRuling extends ReceiptRef {
  readonly ratifiedBy: string
  readonly ratifiedAtMs: number
  readonly supersededCaseIds: readonly string[]
}

export interface GapProposal {
  readonly id: string
  readonly version: number
  readonly title: string
  readonly summary: string
  readonly status: ProposalStatus
  readonly target: { readonly artifactId: string; readonly kind: string; readonly label: string | null }
  readonly diff: { readonly summary: string; readonly before: string; readonly after: string; readonly patch: string }
  readonly episodeIds: readonly string[]
  readonly author: string
  readonly createdAtMs: number
  readonly updatedAtMs: number
  readonly checker: { readonly status: "not_run" | "admitted" | "refused"; readonly diagnostics: readonly { readonly code: string; readonly message: string }[] }
  readonly replay: ProposalReplay | null
  readonly ruling: ProposalRuling | null
  readonly supersedesProposalId: string | null
}

const replayOf = (raw: Json): ProposalReplay => {
  const evalSetVersion = int(raw["evalSetVersion"], "/replay/evalSetVersion")
  if (evalSetVersion < 1) throw new DecodeError("/replay/evalSetVersion must be at least 1")
  const totalCases = int(raw["totalCases"], "/replay/totalCases")
  const flippedCount = int(raw["flippedCount"], "/replay/flippedCount")
  const protectedFlippedCount = int(raw["protectedFlippedCount"], "/replay/protectedFlippedCount")
  const admissionStatus = oneOf(raw["admissionStatus"], "/replay/admissionStatus", ["admitted", "refused"] as const)
  const cases = list(raw["cases"], "/replay/cases", (x, at): ReplayCase => {
    const c = obj(x, at)
    const beforeOutcome = oneOf(c["beforeOutcome"], `${at}/beforeOutcome`, REPLAY_OUTCOMES)
    const afterOutcome = oneOf(c["afterOutcome"], `${at}/afterOutcome`, REPLAY_OUTCOMES)
    const flipped = bool(c["flipped"], `${at}/flipped`)
    if (flipped !== (beforeOutcome !== afterOutcome)) throw new DecodeError(`${at}/flipped contradicts beforeOutcome and afterOutcome`)
    return {
      caseId: str(c["caseId"], `${at}/caseId`),
      episodeId: str(c["episodeId"], `${at}/episodeId`),
      label: str(c["label"], `${at}/label`),
      protected: bool(c["protected"], `${at}/protected`),
      supersededByRuling: bool(c["supersededByRuling"], `${at}/supersededByRuling`),
      beforeOutcome,
      afterOutcome,
      flipped,
      detail: text(c["detail"], `${at}/detail`),
    }
  })
  if (totalCases < cases.length) throw new DecodeError("/replay/totalCases is smaller than /replay/cases length")
  if (flippedCount > totalCases) throw new DecodeError("/replay/flippedCount exceeds /replay/totalCases")
  if (protectedFlippedCount > flippedCount) throw new DecodeError("/replay/protectedFlippedCount exceeds /replay/flippedCount")
  if (totalCases === cases.length) {
    if (cases.filter((c) => c.flipped).length !== flippedCount) throw new DecodeError("/replay/flippedCount does not match /replay/cases")
    if (cases.filter((c) => c.flipped && c.protected).length !== protectedFlippedCount) throw new DecodeError("/replay/protectedFlippedCount does not match /replay/cases")
  }
  if (admissionStatus === "admitted" && cases.some((c) => c.flipped && c.protected && !c.supersededByRuling)) {
    throw new DecodeError("/replay/admissionStatus cannot be admitted when a protected case flips without ruling supersession")
  }
  return {
    evalSetId: str(raw["evalSetId"], "/replay/evalSetId"),
    evalSetName: str(raw["evalSetName"], "/replay/evalSetName"),
    evalSetVersion,
    definitionPin: str(raw["definitionPin"], "/replay/definitionPin"),
    replayedAtMs: int(raw["replayedAtMs"], "/replay/replayedAtMs"),
    totalCases,
    flippedCount,
    protectedFlippedCount,
    admissionStatus,
    refusalReason: text(raw["refusalReason"], "/replay/refusalReason"),
    cases,
  }
}

export const decodeGapProposal = (value: unknown): GapProposal => {
  const record = recordOf(value, GAP_PROPOSAL_TYPE)
  const v = record.values
  const status = oneOf(v["status"], "/status", PROPOSAL_STATUSES)
  const target = obj(v["target"], "/target")
  const diff = obj(v["diff"], "/diff")
  const checker = obj(v["checker"], "/checker")
  const rawReplay = v["replay"] === null || v["replay"] === undefined ? null : obj(v["replay"], "/replay")
  const rawRuling = v["ruling"] === null || v["ruling"] === undefined ? null : obj(v["ruling"], "/ruling")
  if ((status === "ratified") !== (rawRuling !== null)) throw new DecodeError("/ruling must be present exactly when status is ratified")
  return {
    id: record.id,
    version: record.version,
    title: str(v["title"], "/title"),
    summary: str(v["summary"], "/summary"),
    status,
    target: { artifactId: str(target["artifactId"], "/target/artifactId"), kind: str(target["kind"], "/target/kind"), label: text(target["label"], "/target/label") },
    diff: { summary: str(diff["summary"], "/diff/summary"), before: str(diff["before"], "/diff/before"), after: str(diff["after"], "/diff/after"), patch: str(diff["patch"], "/diff/patch") },
    episodeIds: list(v["episodeIds"], "/episodeIds", (x, at) => str(x, at)),
    author: str(v["author"], "/author"),
    createdAtMs: int(v["createdAtMs"], "/createdAtMs"),
    updatedAtMs: int(v["updatedAtMs"], "/updatedAtMs"),
    checker: {
      status: oneOf(checker["status"], "/checker/status", ["not_run", "admitted", "refused"] as const),
      diagnostics: list(checker["diagnostics"], "/checker/diagnostics", (x, at) => {
        const d = obj(x, at)
        return { code: str(d["code"], `${at}/code`), message: str(d["message"], `${at}/message`) }
      }),
    },
    replay: rawReplay === null ? null : replayOf(rawReplay),
    ruling:
      rawRuling === null
        ? null
        : {
            ...receipt(rawRuling, "/ruling"),
            ratifiedBy: str(rawRuling["ratifiedBy"], "/ruling/ratifiedBy"),
            ratifiedAtMs: int(rawRuling["ratifiedAtMs"], "/ruling/ratifiedAtMs"),
            supersededCaseIds: list(rawRuling["supersededCaseIds"], "/ruling/supersededCaseIds", (x, at) => str(x, at)),
          },
    supersedesProposalId: text(v["supersedesProposalId"], "/supersedesProposalId"),
  }
}

export const statusFilter = (status: ProposalStatus | null): string | null =>
  status === null ? null : JSON.stringify({ all: [{ property: "status", op: "eq", value: status }] })

export const servedStatus = (served: readonly Clause[] | null): ProposalStatus | null => {
  for (const clause of served ?? []) {
    if (clause.property !== "status" || clause.op !== "eq") continue
    const found = PROPOSAL_STATUSES.find((status) => status === clause.value)
    if (found !== undefined) return found
  }
  return null
}

export const STATUS_LABEL: Readonly<Record<ProposalStatus, string>> = {
  draft: "Draft",
  submitted: "Submitted",
  admitted: "Admitted",
  refused: "Admission refused",
  ratified: "Ratified",
  withdrawn: "Withdrawn",
}

export const REPLAY_LABEL: Readonly<Record<ReplayOutcome, string>> = { allowed: "Allowed", refused: "Would refuse", would_block: "Would block", waived: "Waived" }

export const ReplayView = ["all", "flipped", "protected"] as const
export type ReplayView = (typeof ReplayView)[number]

export const blocking = (c: ReplayCase): boolean => c.flipped && c.protected && !c.supersededByRuling

export const replayRows = (replay: ProposalReplay, view: ReplayView): readonly ReplayCase[] => {
  const rank = (c: ReplayCase): number => (blocking(c) ? 0 : c.flipped && c.protected ? 1 : c.flipped ? 2 : 3)
  return [...replay.cases]
    .sort((a, b) => rank(a) - rank(b) || a.caseId.localeCompare(b.caseId))
    .filter((c) => (view === "flipped" ? c.flipped : view === "protected" ? c.flipped && c.protected : true))
}
