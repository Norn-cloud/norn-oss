import { Schema } from "effect"

export const EPISODE_TYPE = "learning.Episode"
export const CURATED_CASE_TYPE = "learning.CuratedCase"
export const EVAL_SET_TYPE = "learning.EvalSet"
export const GAP_PROPOSAL_TYPE = "learning.GapProposal"
export const MISFIT_BY_LAW_QUESTION = "learning.misfit_by_law"
export const TRIAGE_OVER_TIME_QUESTION = "learning.triage_over_time"
export const DRAFT_GAP_PROPOSAL = "learning.draft_gap_proposal"

export const LearningSurface = Schema.Literals(["episodes", "cases", "misfit", "proposals"])
export type LearningSurface = typeof LearningSurface.Type

export const REQUIRED_RESOURCES: Readonly<Record<LearningSurface, readonly string[]>> = {
  episodes: [EPISODE_TYPE],
  cases: [CURATED_CASE_TYPE, EVAL_SET_TYPE],
  misfit: [MISFIT_BY_LAW_QUESTION, TRIAGE_OVER_TIME_QUESTION],
  proposals: [GAP_PROPOSAL_TYPE],
}

export const LearningCapabilities = Schema.TaggedUnion({
  Live: {
    objectTypes: Schema.Array(Schema.String),
    publishedQuestions: Schema.Array(Schema.String),
    lawTitles: Schema.Record(Schema.String, Schema.String),
  },
  NotLive: {},
})
export type LearningCapabilities = typeof LearningCapabilities.Type

export const offers = (capabilities: LearningCapabilities, surface: LearningSurface): boolean => {
  if (capabilities._tag === "NotLive") return false
  const names = surface === "misfit" ? capabilities.publishedQuestions : capabilities.objectTypes
  return REQUIRED_RESOURCES[surface].every((name) => names.includes(name))
}

export const lawTitle = (capabilities: LearningCapabilities, lawId: string, fallback: (id: string) => string): string =>
  (capabilities._tag === "Live" ? capabilities.lawTitles[lawId] : undefined) ?? fallback(lawId)
