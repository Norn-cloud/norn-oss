export const keptReads = {
  workInbox: { owner: 0, purpose: true }, workQueue: { owner: 1, purpose: true }, studioView: { owner: 0, purpose: true },
  studioAccess: { owner: 0, purpose: false }, objects: { owner: 1, purpose: false },
  installedViews: { owner: 2, purpose: true }, saved: { owner: 1, purpose: true },
} as const satisfies Record<string, { owner: number; purpose: boolean }>

export const joinedReads = ["orderBook", "ontology", "objectLinks", "objectTimeline", "evidence", "fieldLineage", "automationCatalog",
  "connectorCatalog"] as const

export const serverReads = ["studioAppFile", "loadPlan", "previewPlan", "previewBudget", "checkPlan", "checkStep", "workNames", "workReturn",
  "inspectImport", "workspaceMaps", "connectorRequirements", "profile", "accounts", "organizationDirectory", "readAutomationRun", "cards",
  "reportEvidence", "checkReport", "localScreens", "catalog"] as const

export const decisions = ["studioEdit", "checkStep", "submitStep", "showProtected", "checkReport", "saveReport"] as const

export const plainSends = ["actBudget", "applyPlan", "recordImport", "inspectImport", "workReturn", "connectorChange", "trySample", "sessionChange",
  "selectOrganization", "keepPage", "previewPage", "compose", "openDrawer", "startAutomationRun", "readAutomationRun", "proposeDashboard",
  "setOrderFlag", "studioAppFile"] as const

export type KeptRead = keyof typeof keptReads
export const keptRead = (name: string) => Object.hasOwn(keptReads, name) ? keptReads[name as KeptRead] : undefined
export const joins = (name: string) => Object.hasOwn(keptReads, name) || (joinedReads as readonly string[]).includes(name)
