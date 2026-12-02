import { Activity, Blend, Blocks, Bookmark, BookMarked, ChartBar, ChartLine, ChartPie, Columns2, Database, FileDiff, Fingerprint, FolderOpen, GitCompareArrows, GraduationCap, House, Inbox, LayoutDashboard, Map, Network, Plug, Rows3, Settings, ShieldCheck, Table2, Workflow } from "lucide"

import type { IconData } from "#ui"
import type { PageTag } from "../routes.ts"

export interface Applet {
  readonly id: string
  readonly label: string
  readonly icon: IconData
}

export interface Destination {
  readonly page: PageTag
  readonly href: string
  readonly label: string
  readonly icon: IconData
  readonly applet?: Applet
  readonly group?: string
  readonly owns: readonly PageTag[]
}

const DATA: Applet = { id: "data", label: "Data", icon: Table2 }
const ANALYSIS: Applet = { id: "analysis", label: "Analysis", icon: ChartPie }
const OPERATIONS: Applet = { id: "operations", label: "Operations", icon: Activity }
const LEARNING: Applet = { id: "learning", label: "Learning", icon: GraduationCap }
const BUILDER: Applet = { id: "builder", label: "Builder", icon: Blocks }
const SETTINGS: Applet = { id: "settings", label: "Settings", icon: Settings }

export const APPLETS: readonly Applet[] = [DATA, ANALYSIS, OPERATIONS, LEARNING, BUILDER, SETTINGS]

export const DESTINATIONS: readonly Destination[] = [
  { page: "Home", href: "/", label: "Home", icon: House, owns: ["Home"] },
  { page: "Decisions", href: "/decisions", label: "Inbox", icon: Inbox, owns: ["Decisions"] },
  { page: "Views", href: "/views", label: "Views", icon: Bookmark, applet: DATA, owns: ["Views", "ViewNew", "View", "ViewEdit"] },
  { page: "Records", href: "/objects", label: "Records", icon: Rows3, applet: DATA, owns: ["ObjectTypes", "Records"] },
  { page: "Lake", href: "/lake", label: "Lake", icon: FolderOpen, applet: DATA, owns: ["Lake"] },
  { page: "Metrics", href: "/metrics", label: "Metrics", icon: ChartLine, applet: ANALYSIS, owns: ["Metrics", "MetricNew", "MetricBuild", "Metric"] },
  { page: "Dashboards", href: "/dashboards", label: "Dashboards", icon: LayoutDashboard, applet: ANALYSIS, owns: ["Dashboards", "DashboardNew", "Dashboard", "DashboardEdit"] },
  { page: "Workflows", href: "/workflows", label: "Workflows", icon: Workflow, applet: OPERATIONS, owns: ["Workflows", "Run"] },
  { page: "Imports", href: "/imports", label: "Import triage", icon: Columns2, applet: OPERATIONS, owns: ["Imports"] },
  { page: "LearningEpisodes", href: "/learning/episodes", label: "Episodes", icon: GitCompareArrows, applet: LEARNING, owns: ["LearningEpisodes", "Episode"] },
  { page: "LearningCases", href: "/learning/cases", label: "Cases & eval sets", icon: BookMarked, applet: LEARNING, owns: ["LearningCases"] },
  { page: "LearningMisfit", href: "/learning/misfit", label: "Misfit board", icon: ChartBar, applet: LEARNING, owns: ["LearningMisfit"] },
  { page: "LearningProposals", href: "/learning/proposals", label: "Proposals", icon: FileDiff, applet: LEARNING, owns: ["LearningProposals", "LearningProposal"] },
  { page: "Sources", href: "/sources", label: "Sources", icon: Database, applet: BUILDER, group: "Model", owns: ["Sources", "SourceConcept", "SourceRecord"] },
  { page: "ModelGraph", href: "/model", label: "Model graph", icon: Network, applet: BUILDER, group: "Model", owns: ["ModelGraph"] },
  { page: "SemanticMap", href: "/map", label: "Semantic map", icon: Map, applet: BUILDER, group: "Model", owns: ["SemanticMap"] },
  { page: "Transforms", href: "/transforms", label: "Transforms", icon: Blend, applet: BUILDER, group: "Model", owns: ["Transforms", "Transform"] },
  { page: "Canvas", href: "/canvas", label: "Canvas", icon: Network, applet: BUILDER, group: "Logic", owns: ["Canvas"] },
  { page: "Rules", href: "/rules", label: "Rules", icon: ShieldCheck, applet: BUILDER, group: "Logic", owns: ["Rules"] },
  { page: "Markings", href: "/markings", label: "Markings", icon: Fingerprint, applet: BUILDER, group: "Logic", owns: ["Markings"] },
  { page: "Connections", href: "/connections", label: "Connections", icon: Plug, applet: SETTINGS, owns: ["Connections"] },
]

export const owns = (destination: Destination, page: string): boolean => destination.owns.some((owned) => owned === page)

export const destinationOf = (page: string): Destination | undefined => DESTINATIONS.find((destination) => owns(destination, page))

export const appletOf = (page: string): Applet | undefined => destinationOf(page)?.applet
