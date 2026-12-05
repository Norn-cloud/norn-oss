import { Schema } from "effect"

import type { PageTag } from "../routes.ts"
import type { Destination } from "./nav.ts"

export const Persona = Schema.Literals(["builder", "owner", "cfo", "ops", "risk", "data_domain"])
export type Persona = typeof Persona.Type

export interface PersonaSpec {
  readonly id: Persona
  readonly label: string
  readonly workspace: string
  readonly avatarSeed: string
  readonly pages: ReadonlySet<PageTag> | null
}

const DEFAULT_PERSONA: PersonaSpec = {
  id: "builder",
  label: "App Builder",
  workspace: "Full Studio & internal apps",
  avatarSeed: "Norn Builder",
  pages: null,
}

export const PERSONAS: readonly PersonaSpec[] = [
  DEFAULT_PERSONA,
  {
    id: "owner",
    label: "Business Owner",
    workspace: "Unified Business OS",
    avatarSeed: "Executive Owner",
    pages: new Set<PageTag>(["Home", "Decisions", "Views", "Records", "Lake", "Dashboards", "Metrics", "Workflows"]),
  },
  {
    id: "cfo",
    label: "Finance & FP&A",
    workspace: "Forecasts, metrics & rules",
    avatarSeed: "Finance Lead",
    pages: new Set<PageTag>(["Home", "Metrics", "Dashboards", "Lab", "Views", "Records", "Rules"]),
  },
  {
    id: "ops",
    label: "Operations",
    workspace: "Daily tasks, inbox & lake",
    avatarSeed: "Ops Lead",
    pages: new Set<PageTag>(["Home", "Decisions", "Workflows", "Imports", "Records", "Lake", "Views"]),
  },
  {
    id: "risk",
    label: "Risk & Compliance",
    workspace: "Rules, markings & audit",
    avatarSeed: "Risk Officer",
    pages: new Set<PageTag>(["Home", "Decisions", "Rules", "Markings", "Lab", "LearningEpisodes", "LearningMisfit", "LearningCases", "LearningProposals"]),
  },
  {
    id: "data_domain",
    label: "Data & Domain",
    workspace: "Pipelines, map & ontology",
    avatarSeed: "Data Architect",
    pages: new Set<PageTag>(["Home", "Sources", "SemanticMap", "Lake", "Transforms", "Imports", "Rules", "Markings", "Connections", "Records"]),
  },
]

export const personaOf = (id: Persona): PersonaSpec =>
  PERSONAS.find((item) => item.id === id) ?? DEFAULT_PERSONA

export const visibleForPersona = (persona: Persona, destination: Destination): boolean => {
  const spec = PERSONAS.find((item) => item.id === persona)
  if (spec === undefined || spec.pages === null) return true
  return spec.pages.has(destination.page)
}
