import type { DeclaredClaim } from "./access-relation.ts"

export type AccessAction = { id: string; label: string; detail: string }
export type AccessCell = { id: string; state: "granted" | "constrained" | "none"; label: string; detail: string }
export type AccessRow = { id: string; label: string; detail: string; tag: string; cells: AccessCell[] }
export type AccessMatrix = {
  title: string
  caption: string
  scope: string
  count: string
  selected: string
  empty: boolean
  actions: AccessAction[]
  rows: AccessRow[]
  claims: DeclaredClaim[]
}
