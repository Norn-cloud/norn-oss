/** Minimum read-only connector authoring surface; Rust owns admission and execution. */
import type { Json } from "../canonical.ts"
import { type BuildDiagnostic, Diagnostics, type SourceLocation, located } from "./diagnostics.ts"
import { type EnvelopeOptions, envelope } from "./envelope.ts"

/** Authentication declarations contain logical secret references, never resolved credentials. */
export type ConnectorAuth =
  | { readonly kind: "none" }
  | { readonly kind: "api_key"; readonly authId: string; readonly placement: "header" | "query"; readonly name: string; readonly secretRef: string; readonly prefix?: string; readonly format?: { readonly kind: "raw" } | { readonly kind: "pair"; readonly separator: string }; readonly extraHeaders?: ReadonlyArray<ApiKeyHeader> }
  | { readonly kind: "oauth2"; readonly authId: string; readonly authorizationUrl: string; readonly tokenUrl: string; readonly scopes: ReadonlyArray<string>; readonly clientSecretRef?: string }

/** A further secret header sent beside the API key, e.g. an application key. */
export interface ApiKeyHeader { readonly name: string; readonly secretRef: string; readonly prefix?: string }

interface ResourceOptions {
  readonly resourceId: string
  readonly endpoint: string
  readonly itemsPath: string
  readonly missingItemsIsEmpty?: boolean
  readonly queryParams?: Readonly<Record<string, string>>
}

/** Existing HTTP resources. POST is for host-approved read queries such as Cloudflare analytics; the runtime closes the query and forbids mutations. */
export type ConnectorResource =
  | (ResourceOptions & { readonly kind: "paginated"; readonly method: "GET" | "POST"; readonly pageParam: string; readonly pageSizeParam?: string; readonly pageMode?: "page" | "offset"; readonly pageStart?: number; readonly pageSize?: number })
  | (ResourceOptions & { readonly kind: "cursor"; readonly cursorParam: string; readonly nextCursorPath: string })
  | (ResourceOptions & { readonly kind: "delta"; readonly sinceParam: string; readonly updatedAtPath: string })
  | { readonly kind: "webhook"; readonly resourceId: string; readonly eventType: string; readonly payloadPath: string }
  | { readonly kind: "csv_import"; readonly resourceId: string; readonly delimiter: "," | ";" | "\t"; readonly columns: ReadonlyArray<string> }

/** A source assertion at a fixed watermark in milliseconds. Unspecified mappings remain open. */
type MappingCoverage =
  | { readonly coverage?: "partial"; readonly completeFor?: never }
  | { readonly coverage?: never; readonly completeFor: { readonly asOf: number; readonly maxLagMs: number } }

export type ConnectorMapping = MappingCoverage & (
  | { readonly kind: "field"; readonly resourceId: string; readonly sourcePath: string; readonly targetObjectKind: string; readonly targetField: string }
  | { readonly kind: "external_id"; readonly resourceId: string; readonly sourcePath: string; readonly targetObjectKind: string; readonly externalSource: string }
)

/** One dataset feed of a `norn.pull/1` profile; the Rust pull engine (norn-api `pull`) executes it. */
export interface PullFeed {
  readonly dataset: string
  readonly request: { readonly method: "GET" | "POST"; readonly path: string; readonly query?: Readonly<Record<string, string>>; readonly headers?: Readonly<Record<string, string>>; readonly body?: Json }
  readonly itemsPath: string
  readonly paging:
    | { readonly kind: "keyset" | "snapshot"; readonly size: number }
    | { readonly kind: "cursor"; readonly size: number; readonly nextCursorPath: string; readonly hasNextPath: string }
    | { readonly kind: "last_item"; readonly size: number; readonly cursorPath: string; readonly hasNextPath: string }
    | { readonly kind: "token"; readonly size: number; readonly nextCursorPath: string }
    | { readonly kind: "link_header"; readonly size: number; readonly cursorParam: string; readonly resultsParam?: string }
    | { readonly kind: "offset"; readonly pageSize: number; readonly limitParam: string; readonly offsetParam: string }
    | { readonly kind: "page"; readonly pageSize: number; readonly pageParam: string; readonly pageSizeParam: string; readonly startPage?: number }
  readonly idPath: string
  readonly versionPath: string
  readonly fields: Readonly<Record<string, string>>
  readonly initial:
    | { readonly version: string; readonly id: string | number | null }
    | { readonly version: string; readonly idDecimal: string }
  readonly mode?: "full_snapshot" | "patch"
  readonly versionKind?: "lexicographical" | "int64" | "uint64" | "rfc3339"
}

/** A generic pull profile: the source it observes and its dataset feeds, in order. */
export interface PullProfile {
  readonly source: string
  readonly pipeline: string
  readonly feeds: ReadonlyArray<PullFeed>
  /** Where an oauth2 (client credentials) access token is sent. */
  readonly token?: { readonly header: string; readonly prefix?: string }
}

/** Binds a signed webhook resource to the dataset a Norn.mapping reads; lowers to norn.webhook/1. */
export interface WebhookBinding {
  readonly resourceId: string
  readonly mapping: { readonly artifactId: string; readonly version: string }
  readonly dataset: string
  readonly idPath: string
  readonly signature: { readonly algorithm: "hmac_sha256"; readonly header: string; readonly secretRef: string; readonly prefix?: string; readonly encoding: "hex" | "base64" }
}

export interface ConnectorSpec {
  readonly id: string
  readonly title: string
  readonly version: string
  readonly auth: ConnectorAuth
  readonly resources: ReadonlyArray<ConnectorResource>
  readonly mappings: ReadonlyArray<ConnectorMapping>
  readonly cursor?: { readonly cursorId: string; readonly resourceId: string; readonly storageKey: string }
  readonly deadLetterPolicy?: { readonly maxFailures: number; readonly route: "ledger" | "queue" }
  /** Ordered feeds lower to the existing provider-neutral norn.poll/1 extension. */
  readonly poll?: { readonly feeds: ReadonlyArray<{ readonly resourceId: string; readonly recordKeyPath?: string; readonly fanout?: { readonly parentResourceId: string; readonly pathBinding: string; readonly keyPath: string } }> }
  /** A generic HTTP pull profile; lowers to the norn.pull/1 extension. */
  readonly pull?: PullProfile
  /** Webhook bindings; lower to the norn.webhook/1 extension. */
  readonly webhook?: { readonly bindings: ReadonlyArray<WebhookBinding> }
}

/** Members each pull paging kind declares beside `kind`, as the Rust pull engine reads them. */
const PAGING_KEYS: Readonly<Record<string, ReadonlyArray<string>>> = {
  keyset: ["size"], snapshot: ["size"], cursor: ["size", "nextCursorPath", "hasNextPath"], last_item: ["size", "cursorPath", "hasNextPath"],
  token: ["size", "nextCursorPath"], link_header: ["size", "cursorParam", "resultsParam"], offset: ["pageSize", "limitParam", "offsetParam"],
  page: ["pageSize", "pageParam", "pageSizeParam", "startPage"],
}

export interface ConnectorDef extends ConnectorSpec {
  readonly _tag: "Connector"
  readonly at?: SourceLocation
}

export function connector(meta: ConnectorSpec & { readonly at?: SourceLocation | undefined }): ConnectorDef {
  const { at, ...rest } = meta
  return located({ _tag: "Connector" as const, ...rest }, at)
}

export function lowerConnector(def: ConnectorDef, options: EnvelopeOptions):
  | { readonly ok: true; readonly artifact: Json }
  | { readonly ok: false; readonly diagnostics: ReadonlyArray<BuildDiagnostic> } {
  const diagnostics = new Diagnostics()
  // Direct data builders share the syntax compiler's closed credential boundary.
  const closed = (value: object, allowed: ReadonlyArray<string>, path: string): void => {
    for (const key of Object.keys(value)) if (!allowed.includes(key)) diagnostics.report("NORN-FLOW-LITERAL", `unknown connector member ${path}.${key}`, def.at)
  }
  closed(def, ["_tag", "at", "id", "title", "version", "auth", "resources", "mappings", "cursor", "deadLetterPolicy", "poll", "pull", "webhook"], "connector")
  const authKeys = def.auth.kind === "none" ? ["kind"] : def.auth.kind === "api_key" ? ["kind", "authId", "placement", "name", "secretRef", "prefix", "format", "extraHeaders"] : ["kind", "authId", "authorizationUrl", "tokenUrl", "scopes", "clientSecretRef"]
  closed(def.auth, authKeys, "auth")
  if (def.auth.kind === "api_key" && def.auth.format) closed(def.auth.format, def.auth.format.kind === "pair" ? ["kind", "separator"] : ["kind"], "auth.format")
  if (def.auth.kind === "api_key") for (const header of def.auth.extraHeaders ?? []) closed(header, ["name", "secretRef", "prefix"], "auth.extraHeaders")
  const common = ["kind", "resourceId", "endpoint", "itemsPath", "missingItemsIsEmpty", "queryParams"]
  for (const r of def.resources) closed(r, r.kind === "paginated" ? [...common, "method", "pageParam", "pageSizeParam", "pageMode", "pageStart", "pageSize"] : r.kind === "cursor" ? [...common, "cursorParam", "nextCursorPath"] : r.kind === "delta" ? [...common, "sinceParam", "updatedAtPath"] : r.kind === "webhook" ? ["kind", "resourceId", "eventType", "payloadPath"] : ["kind", "resourceId", "delimiter", "columns"], "resource")
  for (const m of def.mappings) closed(m, ["kind", "resourceId", "sourcePath", "targetObjectKind", "coverage", "completeFor", m.kind === "field" ? "targetField" : "externalSource"], "mapping")
  if (def.cursor) closed(def.cursor, ["cursorId", "resourceId", "storageKey"], "cursor")
  if (def.deadLetterPolicy) closed(def.deadLetterPolicy, ["maxFailures", "route"], "deadLetterPolicy")
  if (def.poll) {
    closed(def.poll, ["feeds"], "poll")
    for (const feed of def.poll.feeds) {
      closed(feed, ["resourceId", "recordKeyPath", "fanout"], "poll.feed")
      if (feed.fanout) closed(feed.fanout, ["parentResourceId", "pathBinding", "keyPath"], "poll.feed.fanout")
    }
  }
  if (def.pull) {
    closed(def.pull, ["source", "pipeline", "feeds", "token"], "pull")
    if (def.pull.token) closed(def.pull.token, ["header", "prefix"], "pull.token")
    for (const feed of def.pull.feeds) {
      closed(feed, ["dataset", "request", "itemsPath", "paging", "idPath", "versionPath", "fields", "initial", "mode", "versionKind"], "pull.feed")
      closed(feed.request, ["method", "path", "query", "headers", "body"], "pull.feed.request")
      closed(feed.paging, ["kind", ...PAGING_KEYS[feed.paging.kind] ?? []], "pull.feed.paging")
      closed(feed.initial, ["version", "id", "idDecimal"], "pull.feed.initial")
    }
  }
  if (def.webhook) {
    closed(def.webhook, ["bindings"], "webhook")
    for (const b of def.webhook.bindings) {
      closed(b, ["resourceId", "mapping", "dataset", "idPath", "signature"], "webhook.binding")
      closed(b.mapping, ["artifactId", "version"], "webhook.binding.mapping")
      closed(b.signature, ["algorithm", "header", "secretRef", "prefix", "encoding"], "webhook.binding.signature")
    }
  }
  if (!/^[a-z][a-z0-9_]*(?:\.[a-z][a-z0-9_]*)+$/.test(def.id)) diagnostics.report("NORN-FLOW-LITERAL", "connector id must be dotted lower-case segments", def.at)
  if (!diagnostics.empty) return { ok: false, diagnostics: diagnostics.items }
  return { ok: true, artifact: envelope(
    { kind: "connector", artifactId: def.id, namespace: def.id.slice(0, def.id.indexOf(".")), name: def.title, version: def.version },
    {
      connectorVersion: "0.1", auth: def.auth, resources: def.resources, mappings: def.mappings,
      cursor: def.cursor, deadLetterPolicy: def.deadLetterPolicy,
      extensions: def.poll || def.pull || def.webhook ? { ...def.poll ? { "norn.poll/1": def.poll } : {}, ...def.pull ? { "norn.pull/1": def.pull } : {}, ...def.webhook ? { "norn.webhook/1": def.webhook } : {} } : undefined,
    }, options,
  ) }
}
