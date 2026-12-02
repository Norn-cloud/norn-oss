import type { Html } from "@effect/ui/html"
import { Option, Schema } from "effect"

import type { Scope } from "#domain/Account"
import { ObjectTypeDeclaration } from "#domain/Answer"
import { metricHeading, type MetricSummary } from "#domain/Metrics"
import type { Workspace } from "#domain/Workspace"
import { catalogOf, type Catalog } from "../../../lib/catalog.ts"
import { MetricCard } from "./MetricCard.ts"

const EntityPayload = Schema.Struct({ objectType: ObjectTypeDeclaration })

export interface Board {
  readonly catalog: Catalog
  readonly declarations: ReadonlyMap<string, ObjectTypeDeclaration>
}

export const boardOf = (workspace: Extract<Workspace, { readonly _tag: "Live" }>): Board => {
  const declarations = new Map<string, ObjectTypeDeclaration>()
  for (const artifact of workspace.artifacts) {
    if (artifact.kind !== "entity") continue
    const decoded = Schema.decodeUnknownOption(EntityPayload)(artifact.payload)
    if (Option.isSome(decoded)) declarations.set(decoded.value.objectType.name, decoded.value.objectType)
  }
  return { catalog: catalogOf(workspace.artifacts), declarations }
}

export const timeTypeOf = (board: Board, metric: MetricSummary): string | null =>
  (metric.timeLinks ?? []).reduce<string | null>((type, link) => (type === null ? null : board.catalog.byName.get(type)?.relationships.find(({ id }) => id === link)?.target ?? null), metric.objectType)

export const fieldsOf = (board: Board, metric: MetricSummary): readonly string[] =>
  (board.declarations.get(metric.objectType ?? "")?.properties ?? []).map(({ id }) => id).filter((id) => id !== metric.expression && id !== metric.timeProperty)

export const MetricCardFor = <M>(h: Html.H<M>, options: { readonly scope: Scope; readonly board: Board; readonly metric: MetricSummary }) =>
  MetricCard(h, {
    key: options.metric.name,
    props: {
      scope: options.scope,
      metric: options.metric,
      objectType: options.board.declarations.get(options.metric.objectType ?? "") ?? null,
      timeType: timeTypeOf(options.board, options.metric),
      fields: fieldsOf(options.board, options.metric),
    },
  })

export const metricWords = (metric: MetricSummary): string => metricHeading(metric, "period")
