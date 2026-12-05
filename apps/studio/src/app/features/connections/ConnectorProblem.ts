import type { Html } from "@effect/ui/html"
import { Cause, Effect, Option, Schema } from "effect"
import { TriangleAlert } from "lucide"

import type { Scope } from "#domain/Account"
import { ConnectorFailure, FixAction, fixLabel, offersButton, Redirect, Requirements, safeConnectorUrl } from "#domain/Connections"
import { connectorRead, type ConnectorRequest, type ConnectorsShape } from "#services/Connectors"
import { Button, Icon } from "#ui"

export const Problem = Schema.Struct({ code: Schema.String, message: Schema.String, action: Schema.NullOr(FixAction) })
export type Problem = typeof Problem.Type

export const problemOf = (failure: ConnectorFailure): Problem => ({ code: failure.code, message: failure.message, action: failure.action })

const enc = encodeURIComponent

export const redirectTo = (raw: string): Effect.Effect<void, ConnectorFailure> =>
  Effect.suspend(() => {
    const origin = typeof location === "undefined" ? "https://studio.invalid" : location.origin
    const safe = safeConnectorUrl(raw, origin)
    if (safe === null) return Effect.fail(new ConnectorFailure({ status: 0, code: "connectors.unsafe_redirect", message: "Refused an unsafe redirect URL from the connector gateway.", action: null }))
    return Effect.sync(() => location.assign(safe))
  })

export const callAndRedirect = (connectors: ConnectorsShape, scope: Scope | null, path: string, request: ConnectorRequest): Effect.Effect<void, ConnectorFailure> =>
  connectors.call(scope, path, request).pipe(Effect.flatMap(connectorRead(Redirect)), Effect.flatMap(({ url }) => redirectTo(url)))

const noLinkedApp = new ConnectorFailure({ status: 409, code: "connectors.account_not_linked", message: "This account is no longer linked to any app; connect it again from its app.", action: null })

const reconnectUrl = (connectors: ConnectorsShape, scope: Scope | null, account: string, apps: readonly string[]): Effect.Effect<string, ConnectorFailure> => {
  const [app, ...rest] = apps
  if (app === undefined) return Effect.fail(noLinkedApp)
  return connectors.call(scope, `/apps/${enc(app)}/accounts`).pipe(
    Effect.flatMap(connectorRead(Requirements)),
    Effect.flatMap(({ requirements }) => {
      const requirement = requirements.find((entry) => entry.account === account)?.requirement
      return requirement === undefined
        ? reconnectUrl(connectors, scope, account, rest)
        : connectors.call(scope, `/apps/${enc(app)}/accounts/${enc(requirement)}/connect`, { method: "POST", body: { account } }).pipe(Effect.flatMap(connectorRead(Redirect)), Effect.map(({ url }) => url))
    }),
  )
}

export const startFix = (connectors: ConnectorsShape, scope: Scope | null, action: FixAction): Effect.Effect<void, ConnectorFailure> => {
  switch (action._tag) {
    case "sign_in_gateway":
      return callAndRedirect(connectors, scope, "/link", { method: "POST" })
    case "connect_account":
      return callAndRedirect(connectors, scope, `/apps/${enc(action.app)}/accounts/${enc(action.requirement)}/connect`, { method: "POST", body: {} })
    case "reconnect_account":
      return (action.app === null
        ? connectors.call(scope, `/accounts/${enc(action.account)}`).pipe(Effect.flatMap(connectorRead(Schema.Struct({ apps: Schema.Array(Schema.String) }))), Effect.map(({ apps }) => apps))
        : Effect.succeed([action.app])
      ).pipe(Effect.flatMap((apps) => reconnectUrl(connectors, scope, action.account, apps)), Effect.flatMap(redirectTo))
    case "ask_admin":
      return Effect.fail(new ConnectorFailure({ status: 403, code: "connectors.ask_admin", message: "Only an organization admin can do this.", action: null }))
  }
}

export const ConnectorProblem = <M>(h: Html.H<M>, problem: Problem, onFix: (action: FixAction) => M) =>
  h.div.attr("role", "alert").attr("data-code", problem.code).class("flex flex-wrap items-center gap-3 px-4 py-3 text-body").children(
    Icon(h, TriangleAlert, { class: "size-4 text-destructive-text" }),
    h.span.class("min-w-0 flex-1").children(problem.message, " ", h.code.class("font-mono text-meta text-muted-foreground").children(problem.code)),
    problem.action === null
      ? null
      : offersButton(problem.action)
        ? Button(h, { onPress: onFix(problem.action), size: "sm" }).children(fixLabel(problem.action))
        : h.span.class("text-muted-foreground").children(`${fixLabel(problem.action)}.`),
  )

export const ProblemOr = <M>(h: Html.H<M>, cause: Cause.Cause<ConnectorFailure>, onFix: (action: FixAction) => M, fallback: string) =>
  Option.match(Cause.findErrorOption(cause), {
    onNone: () => h.p.attr("role", "alert").class("px-4 py-3 text-body text-muted-foreground").children(fallback),
    onSome: (failure) => ConnectorProblem(h, problemOf(failure), onFix),
  })
