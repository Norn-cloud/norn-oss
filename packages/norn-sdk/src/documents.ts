import { HashMap, Option } from "effect"
import { readJson, type ExactJson } from "./exact-json.ts"
import type { Schemas } from "./schema.ts"

/** The representation of an exact runtime value, including any nested numeric tokens. */
export type ExactValue<T> = unknown extends T ? ExactJson
  : T extends number ? string
  : T extends object ? { readonly [K in keyof T]: ExactValue<T[K]> }
  : T

type DecimalFields<T> =
  T extends Schemas["NornQueryRow"] ? "bucket" | "totals" | "value"
    : T extends Schemas["NornQueryMember"] | Schemas["NornNumericContribution"] ? "amounts"
    : T extends Schemas["NornIrLayoutLayoutViewport"] ? "x" | "y" | "zoom"
    : T extends Schemas["NornIrLayoutCanvasPosition"] ? "x" | "y"
    : "width" extends keyof T ? T extends Schemas["NornIrLayoutColumnLayout"] ? "width" : never
    : never

/** A read-only route document. Protocol numbers stay numeric; exact decimals keep their digits. */
export type ExactDocument<T> = T extends object
  ? { readonly [K in keyof T]: K extends DecimalFields<T> ? ExactValue<T[K]> : ExactDocument<T[K]> }
  : T

// These paths are prefixes into success documents. A wildcard selects an array item or map entry.
const question = ["rows.*.bucket", "rows.*.totals", "rows.*.value", "rows.*.members.*.amounts"]
const historicalQuestion = question.map((path) => `result.${path}`)
const answer = [...question, ...historicalQuestion]
const trace = [...historicalQuestion, "contributions.*.amounts", "contributions.*.values"]
const exactPaths: Readonly<Record<string, readonly string[]>> = {
  "/v1/actions": ["items.*.inputSchema"],
  "/v1/cell/definitions:apply": ["plan.diagnostics.*.witness"],
  "/v1/cell/definitions:plan": ["diagnostics.*.witness"],
  "/v1/decisions": ["items.*.call.input", "items.*.inputSchema"],
  "/v1/decisions:requested": ["items.*.call.input"],
  "/v1/definitions": [
    "artifacts", "builtins.*.artifact", "receipt", "layout.artifacts.*.settings",
    "layout.artifacts.*.nodes.*.columns.*.width", "layout.artifacts.*.nodes.*.position", "layout.artifacts.*.viewport",
  ],
  "/v1/definitions/{id}": ["payload"],
  "/v1/definitions:admit": ["diagnostics.*.witness"],
  "/v1/definitions:stage": ["metadata"],
  "/v1/definitions:stage/{stageId}": ["metadata"],
  "/v1/definitions:stage/{stageId}:abort": ["metadata"],
  "/v1/definitions:stage/{stageId}:admit": ["definition.diagnostics.*.witness", "plan.diagnostics.*.witness"],
  "/v1/definitions:stage/{stageId}:install": ["applied.plan.diagnostics.*.witness"],
  "/v1/inbox": [
    "items.*.decision.call.input", "items.*.decision.inputSchema", "items.*.values",
    "items.*.records.*.values", "items.*.records.*.suggestedFix.arguments",
    "items.*.records.*.finding.compared", "items.*.records.*.otherFindings.*.compared",
  ],
  "/v1/mcp": ["result", "error.data.reason.values", "error.data.diagnostics.*.witness"],
  "/v1/objects/{type}": ["records.*.values"],
  "/v1/objects/{type}/{id}": ["values"],
  "/v1/objects/{type}/{id}/findings": ["findings.*.values"],
  "/v1/objects/{type}/{id}/history": ["versions.*.values"],
  "/v1/objects/{type}/{id}/reveal": ["value"],
  "/v1/objects/{type}:profile": [
    "properties.*.min", "properties.*.max", "properties.*.histogram.bins.*.lower",
    "properties.*.histogram.bins.*.upper", "properties.*.quantiles.*.value",
    "properties.*.outliers.lowerFence", "properties.*.outliers.upperFence",
    "properties.*.outliers.q1", "properties.*.outliers.q3", "properties.*.outliers.examples.*.value",
  ],
  "/v1/questions/{question}/answer": answer,
  "/v1/questions/{question}/trace": trace,
  "/v1/questions:compose": ["rows"],
  "/v1/questions:evaluate": answer,
  "/v1/questions:trace": trace,
  "/v1/scenarios/{scenarioId}/actions": ["items.*.inputSchema"],
  "/v1/scenarios/{scenarioId}/objects/{type}": ["records.*.values"],
  "/v1/scenarios/{scenarioId}/objects/{type}/{id}": ["values"],
  "/v1/scenarios/{scenarioId}/questions/{question}/answer": answer,
  "/v1/scenarios/{scenarioId}:diff": [
    "metrics.*.comparison", "metrics.*.refusal.reason.values", "metrics.*.refusal.diagnostics.*.witness",
    "records.*.baseline.values", "records.*.candidate.values",
  ],
  "/v1/scenarios/{scenarioId}:propose": ["items.*.refusal.reason.values", "items.*.refusal.diagnostics.*.witness"],
  "/v1/transforms/{transform}/rows": ["rows.*.values"],
  "/v1/transforms/{transform}/rows/{row}/lineage": ["values"],
  "/v1/transforms:compile": ["artifact", "diagnostics.*.witness"],
}

const selectors = HashMap.fromIterable(Object.entries(exactPaths).map(([route, paths]) => [route, paths.map((path) => path.split("."))] as const))

export function readDocument(text: string, route: string) {
  const paths = Option.getOrUndefined(HashMap.get(selectors, route))
  return readJson(text, (token, at) =>
    paths?.some((path) => path.length <= at.length && path.every((part, i) => part === "*" || part === at[i]))
      ? token
      : Number(token)
  )
}
