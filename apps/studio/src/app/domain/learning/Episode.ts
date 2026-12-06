import { EPISODE_TYPE } from "./Capabilities.ts"
import { DecodeError, int, list, obj, oneOf, receipt, recordOf, str, text, type Clause, type Json, type LearningRecord, type ReceiptRef } from "./Read.ts"

export const AGREEMENTS = ["accepted", "edited", "overridden", "none"] as const
export type Agreement = (typeof AGREEMENTS)[number]
export const OUTCOME_STATES = ["recorded", "open", "overdue"] as const
export type OutcomeState = (typeof OUTCOME_STATES)[number]
export const VERDICTS = ["exception", "noise", "pattern", "gap"] as const
export type Verdict = (typeof VERDICTS)[number]
export const RULE_OUTCOMES = ["allowed", "would_block", "blocked"] as const
export type RuleOutcome = (typeof RULE_OUTCOMES)[number]
const RISKS = ["low", "medium", "high"] as const
const LIFECYCLES = ["candidate", "shadow", "active", "retired"] as const
const STANDINGS = ["context", "measured"] as const

export interface Episode {
  readonly id: string
  readonly version: number
  readonly decision: ReceiptRef & {
    readonly id: string
    readonly recordedAtMs: number
    readonly question: string
    readonly risk: (typeof RISKS)[number]
    readonly options: readonly { readonly id: string; readonly label: string }[]
    readonly choice: string
    readonly note: string | null
    readonly decidedBy: string
  }
  readonly run: { readonly id: string; readonly generation: number; readonly flow: { readonly ruleId: string; readonly version: string; readonly title: string | null }; readonly step: { readonly id: string; readonly label: string | null } }
  readonly recommendation: {
    readonly pick: string
    readonly rationale: string | null
    readonly producer: ReceiptRef & { readonly functionId: string; readonly manifestPin: string; readonly lifecycle: (typeof LIFECYCLES)[number] }
  } | null
  readonly agreement: Agreement
  readonly context: { readonly definitionGeneration: number; readonly asOfCommitSeq: number; readonly subjects: readonly { readonly objectType: string; readonly id: string; readonly label: string | null }[] }
  readonly ruleOutcomes: readonly {
    readonly lawId: string
    readonly title: string
    readonly outcome: RuleOutcome
    readonly waiver: { readonly by: string; readonly reason: string; readonly receiptHash: string } | null
  }[]
  readonly outcome: {
    readonly state: OutcomeState
    readonly spec: { readonly title: string; readonly within: string | null }
    readonly record: (ReceiptRef & { readonly objectType: string; readonly id: string; readonly recordedAtMs: number; readonly values: readonly { readonly name: string; readonly display: string }[] }) | null
  }
  readonly standing: (typeof STANDINGS)[number]
  readonly triage: { readonly verdict: Verdict; readonly reason: string; readonly curator: string; readonly atMs: number } | null
}

const nullable = (value: unknown, at: string): Json | null => (value === null || value === undefined ? null : obj(value, at))

const versionText = (value: unknown, at: string): string => (typeof value === "number" ? String(int(value, at)) : str(value, at))

const decodeValues = (v: Json, id: string, version: number): Episode => {
  const d = obj(v["decision"], "/decision")
  const options = list(d["options"], "/decision/options", (x, at) => {
    const o = obj(x, at)
    return { id: str(o["id"], `${at}/id`), label: str(o["label"], `${at}/label`) }
  })
  const choice = str(d["choice"], "/decision/choice")
  if (!options.some((o) => o.id === choice)) throw new DecodeError("/decision/choice is not one of the decision's options")
  const run = obj(v["run"], "/run")
  const flow = obj(run["flow"], "/run/flow")
  const step = obj(run["step"], "/run/step")
  const rec = v["recommendation"] === null ? null : obj(v["recommendation"], "/recommendation")
  const producer = rec === null ? null : obj(rec["producer"], "/recommendation/producer")
  const ctx = obj(v["context"], "/context")
  const out = obj(v["outcome"], "/outcome")
  const spec = obj(out["spec"], "/outcome/spec")
  const outRec = nullable(out["record"], "/outcome/record")
  const state = oneOf(out["state"], "/outcome/state", OUTCOME_STATES)
  if ((state === "recorded") !== (outRec !== null)) throw new DecodeError("/outcome/record must be present exactly when the outcome is recorded")
  const triage = nullable(v["triage"], "/triage")
  const agreement = oneOf(v["agreement"], "/agreement", AGREEMENTS)
  const pick = rec === null ? null : str(rec["pick"], "/recommendation/pick")
  if ((agreement === "none") !== (pick === null)) throw new DecodeError("/agreement is none exactly when nothing was suggested")
  if (agreement === "accepted" && pick !== choice) throw new DecodeError("/agreement is accepted but the choice is not the suggestion")
  if (agreement === "overridden" && pick === choice) throw new DecodeError("/agreement is overridden but the choice is the suggestion")
  const standing = oneOf(v["standing"], "/standing", STANDINGS)
  if ((standing === "measured") !== (state === "recorded")) throw new DecodeError("/standing is measured exactly when the outcome is recorded")
  return {
    id,
    version,
    decision: {
      ...receipt(d, "/decision"),
      id: str(d["id"], "/decision/id"),
      recordedAtMs: int(d["recordedAtMs"], "/decision/recordedAtMs"),
      question: str(d["question"], "/decision/question"),
      risk: oneOf(d["risk"], "/decision/risk", RISKS),
      options,
      choice,
      note: text(d["note"], "/decision/note"),
      decidedBy: str(d["decidedBy"], "/decision/decidedBy"),
    },
    run: {
      id: str(run["id"], "/run/id"),
      generation: int(run["generation"], "/run/generation"),
      flow: { ruleId: str(flow["ruleId"], "/run/flow/ruleId"), version: versionText(flow["version"], "/run/flow/version"), title: text(flow["title"], "/run/flow/title") },
      step: { id: str(step["id"], "/run/step/id"), label: text(step["label"], "/run/step/label") },
    },
    recommendation:
      rec === null || producer === null || pick === null
        ? null
        : {
            pick,
            rationale: text(rec["rationale"], "/recommendation/rationale"),
            producer: {
              ...receipt(producer, "/recommendation/producer"),
              functionId: str(producer["functionId"], "/recommendation/producer/functionId"),
              manifestPin: str(producer["manifestPin"], "/recommendation/producer/manifestPin"),
              lifecycle: oneOf(producer["lifecycle"], "/recommendation/producer/lifecycle", LIFECYCLES),
            },
          },
    agreement,
    context: {
      definitionGeneration: int(ctx["definitionGeneration"], "/context/definitionGeneration"),
      asOfCommitSeq: int(ctx["asOfCommitSeq"], "/context/asOfCommitSeq"),
      subjects: list(ctx["subjects"], "/context/subjects", (x, at) => {
        const s = obj(x, at)
        return { objectType: str(s["objectType"], `${at}/objectType`), id: str(s["id"], `${at}/id`), label: text(s["label"], `${at}/label`) }
      }),
    },
    ruleOutcomes: list(v["ruleOutcomes"], "/ruleOutcomes", (x, at) => {
      const r = obj(x, at)
      const w = nullable(r["waiver"], `${at}/waiver`)
      return {
        lawId: str(r["lawId"], `${at}/lawId`),
        title: str(r["title"], `${at}/title`),
        outcome: oneOf(r["outcome"], `${at}/outcome`, RULE_OUTCOMES),
        waiver: w === null ? null : { by: str(w["by"], `${at}/waiver/by`), reason: str(w["reason"], `${at}/waiver/reason`), receiptHash: str(w["receiptHash"], `${at}/waiver/receiptHash`) },
      }
    }),
    outcome: {
      state,
      spec: { title: str(spec["title"], "/outcome/spec/title"), within: text(spec["within"], "/outcome/spec/within") },
      record:
        outRec === null
          ? null
          : {
              ...receipt(outRec, "/outcome/record"),
              objectType: str(outRec["objectType"], "/outcome/record/objectType"),
              id: str(outRec["id"], "/outcome/record/id"),
              recordedAtMs: int(outRec["recordedAtMs"], "/outcome/record/recordedAtMs"),
              values: list(outRec["values"], "/outcome/record/values", (x, at) => {
                const o = obj(x, at)
                return { name: str(o["name"], `${at}/name`), display: str(o["display"], `${at}/display`) }
              }),
            },
    },
    standing,
    triage:
      triage === null
        ? null
        : { verdict: oneOf(triage["verdict"], "/triage/verdict", VERDICTS), reason: str(triage["reason"], "/triage/reason"), curator: str(triage["curator"], "/triage/curator"), atMs: int(triage["atMs"], "/triage/atMs") },
  }
}

export const episodeOf = (record: LearningRecord): Episode => decodeValues(record.values, record.id, record.version)

export const decodeEpisode = (value: unknown): Episode => episodeOf(recordOf(value, EPISODE_TYPE))

export const EPISODES_UNAVAILABLE = "This cell doesn't serve decision episodes yet."

export const agreementFilter = (agreement: Agreement | null): string | null =>
  agreement === null ? null : JSON.stringify({ all: [{ property: "agreement", op: "eq", value: agreement }] })

export const servedAgreement = (served: readonly Clause[] | null): Agreement | null => {
  for (const clause of served ?? []) {
    if (clause.property !== "agreement" || clause.op !== "eq") continue
    const found = AGREEMENTS.find((agreement) => agreement === clause.value)
    if (found !== undefined) return found
  }
  return null
}

export const AGREEMENT_STYLE: Readonly<Record<Agreement, { readonly label: string; readonly short: string; readonly hint: string }>> = {
  accepted: { label: "Accepted the suggestion", short: "Accepted", hint: "The person chose what was suggested." },
  edited: { label: "Edited the suggestion", short: "Edited", hint: "The person chose the suggestion's edited variant." },
  overridden: { label: "Overrode the suggestion", short: "Overridden", hint: "The person chose differently from what was suggested. Overrides carry the most to learn from." },
  none: { label: "No suggestion", short: "No suggestion", hint: "Nothing was suggested; the person decided alone." },
}

export const VERDICT_LABEL: Readonly<Record<Verdict, string>> = {
  exception: "Exception",
  noise: "Noise or data issue",
  pattern: "Reusable pattern",
  gap: "System gap",
}

export const OUTCOME_LABEL: Readonly<Record<OutcomeState, string>> = { recorded: "Recorded", open: "Not measured yet", overdue: "Not measured in time" }

export const RULE_LABEL: Readonly<Record<RuleOutcome, string>> = { allowed: "Allowed", would_block: "Would have blocked", blocked: "Blocked" }

export type Severity = "ok" | "warn" | "bad" | "quiet"

export const rulesSummary = (episode: Episode): { readonly text: string; readonly severity: Severity } => {
  const waived = episode.ruleOutcomes.filter((r) => r.outcome === "blocked" && r.waiver !== null).length
  const blocked = episode.ruleOutcomes.filter((r) => r.outcome === "blocked" && r.waiver === null).length
  const wouldBlock = episode.ruleOutcomes.filter((r) => r.outcome === "would_block").length
  if (blocked > 0) return { text: `${blocked} blocked`, severity: "bad" }
  if (waived > 0) return { text: `${waived} waived`, severity: "warn" }
  if (wouldBlock > 0) return { text: `${wouldBlock} would block`, severity: "warn" }
  if (episode.ruleOutcomes.length === 0) return { text: "No rules", severity: "quiet" }
  return { text: `${episode.ruleOutcomes.length} allowed`, severity: "ok" }
}
