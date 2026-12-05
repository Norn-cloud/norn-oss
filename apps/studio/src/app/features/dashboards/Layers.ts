import { GetProposals, RefreshProposals } from "#queries/Assistant"
import { GetDashboard } from "#queries/Dashboards"
import { AdmitDefinition, ListDefinitions, RefreshDefinitions } from "#queries/Definitions"
import { QuestionLayers } from "../questions/Layers.ts"
import { AskAssistant, DecideProposal } from "./DashboardAssistant.ts"
import { SaveDashboard } from "./DashboardEditor.ts"

export const DashboardLayers = [
  ...QuestionLayers,
  ListDefinitions.layer,
  AdmitDefinition.layer,
  GetDashboard.layer,
  RefreshDefinitions.layer,
  GetProposals.layer,
  RefreshProposals.layer,
  AskAssistant.layer,
  DecideProposal.layer,
  SaveDashboard.layer,
] as const
