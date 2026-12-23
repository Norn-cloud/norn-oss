export const keptReads = {
  workInbox: { owner: 0, purpose: true }, workQueue: { owner: 1, purpose: true }, studioView: { owner: 0, purpose: true },
  studioAccess: { owner: 0, purpose: false }, objects: { owner: 1, purpose: false },
  installedViews: { owner: 2, purpose: true }, saved: { owner: 1, purpose: true },
} as const satisfies Record<string, { owner: number; purpose: boolean }>

export const joinedReads = ["orderBook", "ontology", "objectLinks", "objectTimeline", "evidence", "fieldLineage", "automationCatalog",
  "connectorCatalog"] as const

export const serverReads = ["studioAppFile", "loadPlan", "previewPlan", "previewBudget", "checkPlan", "checkStep", "valueOrigin", "workNames", "workReturn",
  "inspectImport", "connectorRequirements", "profile", "accounts", "organizationDirectory", "readAutomationRun", "cards",
  "reportEvidence", "checkReport", "localScreens", "catalog"] as const

export const decisions = ["studioEdit", "checkStep", "submitStep", "showProtected", "checkReport", "saveReport"] as const

export const plainSends = ["actBudget", "applyPlan", "recordImport", "inspectImport", "workReturn", "connectorChange", "trySample", "sessionChange",
  "selectOrganization", "keepPage", "previewPage", "compose", "openDrawer", "startAutomationRun", "readAutomationRun", "proposeDashboard",
  "setOrderFlag", "studioAppFile"] as const

export type KeptRead = keyof typeof keptReads
export const keptRead = (name: string) => Object.hasOwn(keptReads, name) ? keptReads[name as KeptRead] : undefined
export const joins = (name: string) => Object.hasOwn(keptReads, name) || (joinedReads as readonly string[]).includes(name)

export type Marked<T> = T extends readonly (infer Item)[] ? (Item & { held: boolean; away: boolean })[] : T & { held: boolean; away: boolean }

export function shown<T>(value: T, held: boolean, away: boolean, behind: number): Marked<T> {
  const marks = (item: object) => ({ ...item, held, away, ...("behind" in item ? { behind } : {}) })
  return (Array.isArray(value) ? value.map(marks) : marks(value as object)) as Marked<T>
}
