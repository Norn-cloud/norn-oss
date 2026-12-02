import { Schema } from "effect"

import type { Artifact } from "../../lib/wire.ts"

export const FixAction = Schema.Union([
  Schema.TaggedStruct("sign_in_gateway", {}),
  Schema.TaggedStruct("connect_account", { app: Schema.String, requirement: Schema.String }),
  Schema.TaggedStruct("reconnect_account", { app: Schema.NullOr(Schema.String), account: Schema.String }),
  Schema.TaggedStruct("ask_admin", {}),
])
export type FixAction = typeof FixAction.Type

export class ConnectorFailure extends Schema.TaggedError<ConnectorFailure>()("ConnectorFailure", {
  status: Schema.Number,
  code: Schema.String,
  message: Schema.String,
  action: Schema.NullOr(FixAction),
}) {}

const text = (value: unknown): value is string => typeof value === "string" && value !== ""

export const fixActionOf = (value: unknown): FixAction | null => {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null
  const kind: unknown = Reflect.get(value, "kind")
  const app: unknown = Reflect.get(value, "app")
  const requirement: unknown = Reflect.get(value, "requirement")
  const account: unknown = Reflect.get(value, "account")
  switch (kind) {
    case "sign_in_gateway":
      return { _tag: "sign_in_gateway" }
    case "ask_admin":
      return { _tag: "ask_admin" }
    case "connect_account":
      return text(app) && text(requirement) ? { _tag: "connect_account", app, requirement } : null
    case "reconnect_account":
      return text(account) && (app === null || text(app)) ? { _tag: "reconnect_account", app: text(app) ? app : null, account } : null
    default:
      return null
  }
}

export const offersButton = (action: FixAction): boolean => action._tag !== "ask_admin"

export const fixLabel = (action: FixAction): string => {
  switch (action._tag) {
    case "sign_in_gateway":
      return "Sign in to the gateway again"
    case "connect_account":
      return "Connect an account"
    case "reconnect_account":
      return "Reconnect the account"
    case "ask_admin":
      return "Ask an organization admin"
  }
}

export const safeConnectorUrl = (raw: string, origin: string): string | null => {
  if (raw.trim() === "") return null
  try {
    const parsed = new URL(raw, origin)
    if (parsed.protocol === "https:") return parsed.href
    if (parsed.protocol === "http:" && (parsed.origin === origin || parsed.hostname === "localhost" || parsed.hostname === "127.0.0.1" || parsed.hostname === "[::1]")) return parsed.href
    return null
  } catch {
    return null
  }
}

export const GatewayStatus = Schema.Struct({ gateway: Schema.NullOr(Schema.String), linked: Schema.Boolean })
export type GatewayStatus = typeof GatewayStatus.Type

export const ConnectorApp = Schema.Struct({ id: Schema.String, name: Schema.String })
export const ConnectorAccount = Schema.Struct({ id: Schema.String, provider: Schema.String, label: Schema.String })

export const Inventory = Schema.Struct({
  apps: Schema.Array(ConnectorApp),
  accounts: Schema.Array(ConnectorAccount),
})
export type Inventory = typeof Inventory.Type

export const Requirement = Schema.Struct({ requirement: Schema.String, account: Schema.NullOr(Schema.String), state: Schema.NullOr(Schema.String) })
export type Requirement = typeof Requirement.Type

export const Requirements = Schema.Struct({ requirements: Schema.Array(Requirement) })

export const AccountDetail = Schema.Struct({
  id: Schema.String,
  provider: Schema.String,
  label: Schema.String,
  apps: Schema.Array(Schema.String),
  health: Schema.NullOr(Schema.String),
})
export type AccountDetail = typeof AccountDetail.Type

export const RunRole = Schema.Literals(["member", "admin"])
export type RunRole = typeof RunRole.Type

export const InputMapping = Schema.Record(Schema.String, Schema.Struct({ fixed: Schema.Unknown }))
export type InputMapping = typeof InputMapping.Type

export const Binding = Schema.Struct({
  id: Schema.String,
  app: Schema.String,
  tool: Schema.String,
  label: Schema.String,
  inputMapping: InputMapping,
  runRole: RunRole,
  updatedBy: Schema.String,
  updatedAt: Schema.Number,
  manifestDigest: Schema.String,
  connectorRef: Schema.String,
  definition: Schema.NullOr(Schema.Struct({ id: Schema.String, version: Schema.Number })),
  state: Schema.optionalKey(Schema.String),
})
export type Binding = typeof Binding.Type

export const Bindings = Schema.Struct({ bindings: Schema.Array(Binding), manage: Schema.Boolean })
export type Bindings = typeof Bindings.Type

export const Tool = Schema.Struct({
  app: Schema.String,
  name: Schema.String,
  description: Schema.NullOr(Schema.String),
  inputSchema: Schema.Unknown,
  bindings: Schema.Array(Schema.String),
})
export type Tool = typeof Tool.Type

export const Tools = Schema.Struct({ tools: Schema.Array(Tool) })

export const Redirect = Schema.Struct({ url: Schema.String })

export const showValue = (value: unknown): string => (typeof value === "string" ? value : (JSON.stringify(value) ?? ""))

export const CONNECTION_TYPE = "source.Connection"

const Count = Schema.optionalKey(Schema.NullOr(Schema.NumberFromString))
const Text = Schema.optionalKey(Schema.NullOr(Schema.String))

export const SourceConnection = Schema.Struct({
  id: Schema.String,
  values: Schema.Struct({
    system: Text,
    label: Text,
    target: Text,
    status: Text,
    last_sync_started_at: Text,
    last_sync_ended_at: Text,
    watermark: Text,
    rows_read: Count,
    rows_landed: Count,
    rows_quarantined: Count,
    last_error_code: Text,
    last_error_message: Text,
    quarantine_reasons: Text,
  }),
})
export type SourceConnection = typeof SourceConnection.Type

export const SourceConnections = Schema.Struct({ records: Schema.Array(SourceConnection) })
export type SourceConnections = typeof SourceConnections.Type

export const declaresConnections = (artifacts: readonly Artifact[]): boolean =>
  artifacts.some((artifact) => {
    if (artifact.kind !== "entity") return false
    const objectType: unknown = Reflect.get(artifact.payload, "objectType")
    return typeof objectType === "object" && objectType !== null && Reflect.get(objectType, "name") === CONNECTION_TYPE
  })

export const instantWords = (iso: string | null | undefined): string => {
  if (iso === null || iso === undefined || iso === "") return "—"
  const at = new Date(iso)
  return Number.isNaN(at.getTime()) ? iso : at.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })
}

export const countWords = (value: number | null | undefined): string => (value === null || value === undefined ? "—" : String(value))
