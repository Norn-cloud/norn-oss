import { Schema } from "effect"

import { Scope } from "./Account.ts"
import { Predicate, type SortKey } from "./Records.ts"

export const SavedView = Schema.Struct({
  title: Schema.String,
  description: Schema.optionalKey(Schema.String),
  space: Schema.optionalKey(Schema.String),
  objectType: Schema.String,
  filter: Schema.optionalKey(Predicate),
  sort: Schema.optionalKey(Schema.String),
  columns: Schema.optionalKey(Schema.Array(Schema.String)),
})
export type SavedView = typeof SavedView.Type

export const StoredView = Schema.Struct({ id: Schema.String, version: Schema.Number, scope: Scope, view: SavedView })
export type StoredView = typeof StoredView.Type

export const ViewSaved = Schema.TaggedUnion({
  Saved: { id: Schema.String, version: Schema.Number },
  Refused: { problem: Schema.String },
  Conflict: {},
})
export type ViewSaved = typeof ViewSaved.Type

export const VIEW_KIND = "view"

export const viewPrefix = (objectType: string): string => `studio.view.${objectType.toLowerCase().replaceAll(/[^a-z0-9]+/g, "_")}.`

export const newViewId = (objectType: string, title: string, tail: string): string =>
  `${viewPrefix(objectType)}${title.toLowerCase().replaceAll(/[^a-z0-9]+/g, "_").replaceAll(/^_+|_+$/g, "").slice(0, 40) || "view"}_${tail}`

export const sortText = (sort: readonly SortKey[]): string | undefined => (sort.length === 0 ? undefined : sort.map(({ property, direction }) => `${property}:${direction}`).join(","))

export const sortKeys = (text: string | undefined): readonly SortKey[] =>
  (text ?? "")
    .split(",")
    .filter((part) => part !== "")
    .flatMap((part) => {
      const [property = "", direction] = part.split(":")
      return property !== "" && (direction === "asc" || direction === "desc") ? [{ property, direction }] : []
    })

export const cleanView = (view: SavedView): SavedView => {
  const filter = view.filter !== undefined && view.filter.all.length > 0 ? view.filter : undefined
  const sort = view.sort?.trim()
  const columns = view.columns !== undefined && view.columns.length > 0 ? view.columns : undefined
  return {
    title: view.title.trim(),
    objectType: view.objectType,
    ...(view.description === undefined || view.description.trim() === "" ? {} : { description: view.description.trim() }),
    ...(view.space === undefined || view.space.trim() === "" ? {} : { space: view.space.trim() }),
    ...(filter === undefined ? {} : { filter }),
    ...(sort === undefined || sort === "" ? {} : { sort }),
    ...(columns === undefined ? {} : { columns }),
  }
}

export interface GridQueryLike {
  readonly filter: Predicate | null
  readonly sort: readonly SortKey[]
  readonly columns: readonly string[]
}

export const viewOfQuery = (title: string, objectType: string, query: GridQueryLike): SavedView => cleanView({
  title,
  objectType,
  ...(query.filter === null ? {} : { filter: query.filter }),
  ...(sortText(query.sort) === undefined ? {} : { sort: sortText(query.sort) ?? "" }),
  columns: query.columns,
})

const sameColumns = (a: readonly string[], b: readonly string[]): boolean => a.length === b.length && a.every((column, index) => column === b[index])

export const viewDiffers = (saved: SavedView, shown: SavedView): boolean =>
  JSON.stringify(saved.filter ?? null) !== JSON.stringify(shown.filter ?? null) || (saved.sort ?? "") !== (shown.sort ?? "") || !sameColumns(saved.columns ?? [], shown.columns ?? [])

export const openedQuery = (stored: StoredView): GridQueryLike => ({ filter: stored.view.filter ?? null, sort: sortKeys(stored.view.sort), columns: stored.view.columns ?? [] })
