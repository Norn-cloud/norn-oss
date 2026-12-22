import type { IdentityMark } from "./identity.ts"
export type AccessCondition = { kind: "creator" | "updater" | "both" | "requester" | "when" | "rule"; field: string; operator: string; value: string }
export type AccessEvery = { role: string; type: string; fields: string[]; limited: string[] }
export type AccessGridCell = {
  id: string
  row: string
  column: string
  state: "allowed" | "checked" | "none"
  read: boolean
  change: "none" | "added" | "removed" | "changed"
  conditions: AccessCondition[]
  every: AccessEvery[]
  locked: string
}
export type AccessGridRow = { id: string; label: string; detail: string; cells: AccessGridCell[] }
export type AccessGridGroup = { id: string; label: string; fixed: boolean; rows: AccessGridRow[] }
export type AccessGridColumn = { id: string; label: string; people: number; here: boolean }
export type AccessRisk = {
  id: string
  kind: "self" | "partial" | "nobody" | "stuck" | "wide"
  group: string
  row: string
  roles: string[]
  object: string
  action: string
  people: string[]
  conditions: AccessCondition[]
  every: AccessEvery[]
}
export type AccessSource = { role: string; label: string; group: string }
export type PersonAction = {
  id: string
  label: string
  read: boolean
  allowed: boolean
  sources: AccessSource[]
  conditions: AccessCondition[]
  every: AccessEvery[]
  givers: string[]
}
export type PersonObject = { id: string; label: string; actions: PersonAction[] }
export type RoleGroup = { id: string; label: string }
export type PersonRole = { id: string; label: string; direct: boolean; groups: RoleGroup[]; change: string }
export type PersonAccess = { id: string; name: string; mark: IdentityMark; apps: string[]; roles: PersonRole[]; objects: PersonObject[] }
export type AccessPerson = { id: string; name: string; mark: IdentityMark; roles: string[]; groups: string[] }
export type AccessChange = { id: string; person: string; mark: IdentityMark; gains: AccessGain[]; loses: AccessGain[] }
export type AccessGain = { action: string; object: string }
export type AccessChoice = { id: string; label: string; short: string; icon: string; tone: string; owner: string }
export type AccessChoices = { items: AccessChoice[]; pills: boolean }
export type AccessPage = {
  view: "roles" | "people" | "person"
  views: AccessChoices
  scopes: AccessChoices
  editable: boolean
  columns: AccessGridColumn[]
  groups: AccessGridGroup[]
  risks: AccessRisk[]
  people: AccessPerson[]
  person: PersonAccess[]
  changes: AccessChange[]
  count: number
  undo: boolean
}
