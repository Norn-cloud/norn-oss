import { Command, Query } from "@effect/ui"
import { Effect, Schema } from "effect"

import { Scope } from "#domain/Account"
import { AccountDetail, Bindings, ConnectorFailure, GatewayStatus, Inventory, Requirements, Tools } from "#domain/Connections"
import { connectorRead, Connectors } from "#services/Connectors"

export const ConnectorsTag = Query.Tag("studio/Connectors")

const enc = encodeURIComponent


export class GetGatewayStatus extends Query.Service<GetGatewayStatus>()("studio/GetGatewayStatus", {
  args: Schema.NullOr(Scope),
  success: GatewayStatus,
  error: ConnectorFailure,
  staleTime: "30 seconds",
  tags: [ConnectorsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const connectors = yield* Connectors
      return (scope) => connectors.call(scope, "/status").pipe(Effect.flatMap(connectorRead(GatewayStatus)))
    }),
  )
}

export class GetInventory extends Query.Service<GetInventory>()("studio/GetInventory", {
  args: Schema.NullOr(Scope),
  success: Inventory,
  error: ConnectorFailure,
  staleTime: "30 seconds",
  tags: [ConnectorsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const connectors = yield* Connectors
      return (scope) => connectors.call(scope, "/inventory").pipe(Effect.flatMap(connectorRead(Inventory)))
    }),
  )
}

export class GetRequirements extends Query.Service<GetRequirements>()("studio/GetRequirements", {
  args: Schema.Struct({ scope: Schema.NullOr(Scope), app: Schema.String }),
  success: Requirements,
  error: ConnectorFailure,
  staleTime: "30 seconds",
  tags: [ConnectorsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const connectors = yield* Connectors
      return ({ scope, app }) => connectors.call(scope, `/apps/${enc(app)}/accounts`).pipe(Effect.flatMap(connectorRead(Requirements)))
    }),
  )
}

export class GetAccountDetail extends Query.Service<GetAccountDetail>()("studio/GetAccountDetail", {
  args: Schema.Struct({ scope: Schema.NullOr(Scope), account: Schema.String }),
  success: AccountDetail,
  error: ConnectorFailure,
  staleTime: "30 seconds",
  tags: [ConnectorsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const connectors = yield* Connectors
      return ({ scope, account }) => connectors.call(scope, `/accounts/${enc(account)}`).pipe(Effect.flatMap(connectorRead(AccountDetail)))
    }),
  )
}

export class GetBindings extends Query.Service<GetBindings>()("studio/GetBindings", {
  args: Schema.NullOr(Scope),
  success: Bindings,
  error: ConnectorFailure,
  staleTime: "30 seconds",
  tags: [ConnectorsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const connectors = yield* Connectors
      return (scope) => connectors.call(scope, "/bindings").pipe(Effect.flatMap(connectorRead(Bindings)))
    }),
  )
}

export class GetTools extends Query.Service<GetTools>()("studio/GetTools", {
  args: Schema.Struct({ scope: Schema.NullOr(Scope), app: Schema.String }),
  success: Tools,
  error: ConnectorFailure,
  staleTime: "30 seconds",
  tags: [ConnectorsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const connectors = yield* Connectors
      return ({ scope, app }) => connectors.call(scope, `/apps/${enc(app)}/tools`).pipe(Effect.flatMap(connectorRead(Tools)))
    }),
  )
}

export class RetryConnectors extends Command.Service<RetryConnectors>()("studio/RetryConnectors", {
  invalidates: () => [ConnectorsTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}
