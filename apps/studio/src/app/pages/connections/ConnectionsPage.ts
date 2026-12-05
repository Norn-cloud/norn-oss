import { Command, Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Cable, Plug } from "lucide"

import { Scope } from "#domain/Account"
import { FixAction, type ConnectorFailure, type Inventory, type Requirement } from "#domain/Connections"
import { ConnectorsTag, GetAccountDetail, GetGatewayStatus, GetInventory, GetRequirements, RetryConnectors } from "#queries/Connectors"
import { Connectors } from "#services/Connectors"
import { Badge, Button, Dialog, EmptyState, Panel, ReadWaiting } from "#ui"
import { callAndRedirect, ConnectorProblem, Problem, ProblemOr, problemOf, startFix } from "../../features/connections/ConnectorProblem.ts"
import { ToolBindings } from "../../features/connections/ToolBindings.ts"

const GATEWAY = "gateway"

export const ConnectionsMessage = UiSchema.TaggedEnum({
  ClickedRetry: {},
  ClickedSignIn: {},
  ClickedUnlink: {},
  ClickedConnect: { key: Schema.String, app: Schema.String, requirement: Schema.String, account: Schema.NullOr(Schema.String) },
  ToggledView: { key: Schema.String, account: Schema.String },
  ClickedRename: { key: Schema.String, label: Schema.String },
  UpdatedRename: { key: Schema.String, text: Schema.String },
  SubmittedRename: { key: Schema.String, account: Schema.String },
  ClickedCancelRename: { key: Schema.String },
  ClickedDisconnect: { key: Schema.String, app: Schema.String, requirement: Schema.String, account: Schema.String, label: Schema.String },
  ConfirmedDisconnect: {},
  RequestedCloseDisconnect: {},
  ClickedFix: { key: Schema.String, action: FixAction },
  SucceededConnectorCall: { key: Schema.String },
  FailedConnectorCall: { key: Schema.String, problem: Problem },
})
export type ConnectionsMessage = typeof ConnectionsMessage.Type

const ConnectorMethod = Schema.Literals(["POST", "PATCH", "DELETE"])

export class ConnectionsCall extends Command.Service<ConnectionsCall>()("connections/ConnectionsCall", {
  args: { scope: Schema.NullOr(Scope), key: Schema.String, path: Schema.String, method: ConnectorMethod, body: Schema.Unknown, redirect: Schema.Boolean },
  success: ConnectionsMessage,
  invalidates: () => [ConnectorsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const connectors = yield* Connectors
      return ({ scope, key, path, method, body, redirect }) =>
        (redirect ? callAndRedirect(connectors, scope, path, { method, body }) : connectors.call(scope, path, { method, ...(body === undefined ? {} : { body }) })).pipe(
          Effect.match({
            onSuccess: () => ConnectionsMessage.SucceededConnectorCall({ key }),
            onFailure: (failure: ConnectorFailure) => ConnectionsMessage.FailedConnectorCall({ key, problem: problemOf(failure) }),
          }),
        )
    }),
  )
}

export class ConnectionsFix extends Command.Service<ConnectionsFix>()("connections/ConnectionsFix", {
  args: { scope: Schema.NullOr(Scope), key: Schema.String, action: FixAction },
  success: ConnectionsMessage,
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const connectors = yield* Connectors
      return ({ scope, key, action }) =>
        startFix(connectors, scope, action).pipe(
          Effect.match({
            onSuccess: () => ConnectionsMessage.SucceededConnectorCall({ key }),
            onFailure: (failure) => ConnectionsMessage.FailedConnectorCall({ key, problem: problemOf(failure) }),
          }),
        )
    }),
  )
}

const Disconnecting = Schema.Struct({ key: Schema.String, app: Schema.String, requirement: Schema.String, account: Schema.String, label: Schema.String })

const enc = encodeURIComponent

const Note = <M>(h: Html.H<M>, text: string) => h.p.class("px-4 py-3 text-body text-muted-foreground").children(text)

const rowKey = (app: string, requirement: Requirement): string => `${app}:${requirement.requirement}:${requirement.account ?? ""}`

const without = <A>(record: Readonly<Record<string, A>>, key: string): Readonly<Record<string, A>> => Object.fromEntries(Object.entries(record).filter(([name]) => name !== key))

export const ConnectionsPageNoDeps = Html.component({
  name: "ConnectionsPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({
    busy: Schema.Array(Schema.String),
    problems: Schema.Record(Schema.String, Problem),
    renaming: Schema.Record(Schema.String, Schema.String),
    open: Schema.Record(Schema.String, Schema.String),
    disconnecting: Schema.NullOr(Disconnecting),
  }),
  message: ConnectionsMessage,
  queries: {
    status: { query: GetGatewayStatus, args: ({ props }) => props.scope },
    inventory: { query: GetInventory, args: ({ props, queries }) => (AsyncResult.isSuccess(queries.status) && queries.status.value.linked ? props.scope : undefined) },
    requirements: {
      queryMany: GetRequirements,
      args: ({ props, queries }) => (AsyncResult.isSuccess(queries.inventory) ? queries.inventory.value.apps.map(({ id }) => ({ scope: props.scope, app: id })) : []),
    },
    details: { queryMany: GetAccountDetail, args: ({ props, model }) => Object.values(model.open).map((account) => ({ scope: props.scope, account })) },
  },
  restore: (model) => ({ ...model, busy: [], disconnecting: null }),
}).make({
  init: () => ({ busy: [], problems: {}, renaming: {}, open: {}, disconnecting: null }),
  update: ($, message) => {
    const scope = $.props.scope
    const start = (key: string, path: string, method: "POST" | "PATCH" | "DELETE", body: unknown, redirect: boolean) =>
      $.model.busy.includes(key) ? $.model : $.evolve({ busy: (busy) => [...busy, key], problems: (problems) => without(problems, key) }).run(ConnectionsCall.make({ scope, key, path, method, body, redirect }))
    return ConnectionsMessage.match(message, {
      ClickedRetry: () => $.run(RetryConnectors.make()),
      ClickedSignIn: () => start(GATEWAY, "/link", "POST", undefined, true),
      ClickedUnlink: () => start(GATEWAY, "/unlink", "POST", undefined, false),
      ClickedConnect: ({ key, app, requirement, account }) => start(key, `/apps/${enc(app)}/accounts/${enc(requirement)}/connect`, "POST", account === null ? {} : { account }, true),
      ToggledView: ({ key, account }) => $.evolve({ open: (open) => (key in open ? without(open, key) : { ...open, [key]: account }) }),
      ClickedRename: ({ key, label }) => $.evolve({ renaming: (renaming) => ({ ...renaming, [key]: label }) }),
      UpdatedRename: ({ key, text }) => $.evolve({ renaming: (renaming) => ({ ...renaming, [key]: text }) }),
      SubmittedRename: ({ key, account }) => {
        const label = $.model.renaming[key]
        return label === undefined ? $.model : start(key, `/accounts/${enc(account)}`, "PATCH", { label }, false)
      },
      ClickedCancelRename: ({ key }) => $.evolve({ renaming: (renaming) => without(renaming, key) }),
      ClickedDisconnect: (disconnecting) => $.evolve({ disconnecting }),
      RequestedCloseDisconnect: () => $.evolve({ disconnecting: null }),
      ConfirmedDisconnect: () => {
        const target = $.model.disconnecting
        if (target === null) return $.model
        if ($.model.busy.includes(target.key)) return $.evolve({ disconnecting: null })
        return $.evolve({ disconnecting: null, busy: (busy) => [...busy, target.key], problems: (problems) => without(problems, target.key) }).run(
          ConnectionsCall.make({ scope, key: target.key, path: `/apps/${enc(target.app)}/accounts/${enc(target.requirement)}/${enc(target.account)}`, method: "DELETE", body: undefined, redirect: false }),
        )
      },
      ClickedFix: ({ key, action }) => $.evolve({ busy: (busy) => [...busy, key] }).run(ConnectionsFix.make({ scope, key, action })),
      SucceededConnectorCall: ({ key }) => $.evolve({ busy: (busy) => busy.filter((entry) => entry !== key), renaming: (renaming) => without(renaming, key) }),
      FailedConnectorCall: ({ key, problem }) => $.evolve({ busy: (busy) => busy.filter((entry) => entry !== key), problems: (problems) => ({ ...problems, [key]: problem }) }),
    })
  },
  head: () => [Head.title("Connections")],
  view: (h, model) => {
    const fix = (key: string) => (action: FixAction) => ConnectionsMessage.ClickedFix({ key, action })
    const problemAt = (key: string) => {
      const problem = model.problems[key]
      return problem === undefined ? null : ConnectorProblem(h, problem, fix(key))
    }
    const status = h.queries.status
    const linked = AsyncResult.isSuccess(status) && status.value.linked
    const AccountRow = (app: string, requirement: Requirement, inventory: Inventory) => {
      const key = rowKey(app, requirement)
      const account = requirement.account
      const label = inventory.accounts.find((entry) => entry.id === account)?.label ?? null
      const busy = model.busy.includes(key)
      const renaming = model.renaming[key]
      const detail = account === null ? undefined : h.queries.details.find((entry) => entry.args.account === account)?.result
      return h.div.key(key).attr("data-requirement", requirement.requirement).class("border-t border-(--well-border) first:border-t-0").children(
        h.div.class("flex flex-wrap items-center gap-2 px-4 py-3").children(
          h.div.class("min-w-0 flex-1").children(
            h.div.children(account === null ? requirement.requirement : (label ?? account)),
            h.div.class("text-meta text-muted-foreground").children(`${requirement.requirement}${requirement.state === null ? "" : ` · ${requirement.state.replaceAll("_", " ")}`}`),
          ),
          account === null
            ? Button(h, { onPress: ConnectionsMessage.ClickedConnect({ key, app, requirement: requirement.requirement, account: null }), variant: "primary", size: "sm", busy }).children("Connect")
            : h.div.class("flex flex-wrap gap-2").children(
                Button(h, { onPress: ConnectionsMessage.ToggledView({ key, account }), variant: "ghost", size: "sm" }).attr("aria-expanded", key in model.open ? "true" : "false").children("View"),
                Button(h, { onPress: ConnectionsMessage.ClickedConnect({ key, app, requirement: requirement.requirement, account }), size: "sm", busy }).children("Reconnect"),
                Button(h, { onPress: ConnectionsMessage.ClickedRename({ key, label: label ?? "" }), size: "sm" }).children("Rename"),
                Button(h, { onPress: ConnectionsMessage.ClickedDisconnect({ key, app, requirement: requirement.requirement, account, label: label ?? account }), size: "sm", disabled: busy }).children("Disconnect"),
              ),
        ),
        renaming === undefined || account === null
          ? null
          : h.form.attr("aria-label", "Rename account").class("flex gap-2 px-4 pb-3").on("submit", ConnectionsMessage.SubmittedRename({ key, account })).children(
              h.input
                .attr("aria-label", "Account name")
                .attr("maxlength", "120")
                .class("h-9 min-w-0 flex-1 rounded-(--radius-search) border border-input bg-background px-3 text-body outline-none focus-visible:outline-2 focus-visible:outline-ring")
                .value(renaming)
                .on("input", ({ value }) => ConnectionsMessage.UpdatedRename({ key, text: value })),
              Button(h, { onPress: ConnectionsMessage.SubmittedRename({ key, account }), variant: "primary", size: "sm", submit: true, busy }).children("Save"),
              Button(h, { onPress: ConnectionsMessage.ClickedCancelRename({ key }), variant: "ghost", size: "sm" }).children("Cancel"),
            ),
        account === null || !(key in model.open) || detail === undefined
          ? null
          : h.div.class("px-4 pb-3").children(
              AsyncResult.match(detail, {
                onInitial: () => Note(h, "Loading…"),
                onFailure: (failure) => ProblemOr(h, failure.cause, fix(key), "The account could not be read."),
                onSuccess: ({ value }) =>
                  h.dl.class("grid grid-cols-[8rem_minmax(0,1fr)] gap-x-3 gap-y-1 text-body").children(
                    h.dt.class("text-muted-foreground").children("Provider"),
                    h.dd.children(value.provider),
                    h.dt.class("text-muted-foreground").children("Used by"),
                    h.dd.children(value.apps.join(", ") || "—"),
                    h.dt.class("text-muted-foreground").children("Health"),
                    h.dd.children(value.health ?? "not checked"),
                    h.dt.class("text-muted-foreground").children("Account id"),
                    h.dd.class("font-mono text-meta").children(value.id),
                  ),
              }),
            ),
        problemAt(key),
      )
    }
    return h.section.class("flex flex-col gap-6").children(
      h.div.class("flex flex-col gap-2").children(
        h.h1.class("text-title tracking-[-0.02em] text-foreground").children("Connections"),
        h.p.class("max-w-2xl text-body text-muted-foreground").children("Sign in to the tool gateway and connect the accounts your tools use. Credentials stay in the gateway; Norn keeps only the tool bindings your organization makes."),
      ),
      Panel(h, {
        title: "Tool gateway",
        icon: Plug,
        action: AsyncResult.isSuccess(status) && status.value.gateway !== null ? [status.value.gateway] : [],
        children: [
          AsyncResult.match(status, {
            onInitial: () => Note(h, "Checking…"),
            onFailure: (failure) =>
              ProblemOr(h, failure.cause, fix(GATEWAY), "The gateway status could not be read."),
            onSuccess: ({ value }) =>
              value.gateway === null
                ? Note(h, "No tool gateway is configured for this deployment.")
                : h.div.class("flex flex-wrap items-center gap-3 px-4 py-3").children(
                    Badge(h, value.linked ? "success" : "neutral").children(value.linked ? "Signed in" : "Not signed in"),
                    value.linked
                      ? h.div.class("flex flex-wrap gap-2").children(
                          Button(h, { onPress: ConnectionsMessage.ClickedSignIn(), size: "sm", busy: model.busy.includes(GATEWAY) }).children("Reconnect"),
                          Button(h, { onPress: ConnectionsMessage.ClickedUnlink(), size: "sm", disabled: model.busy.includes(GATEWAY) }).children("Disconnect"),
                        )
                      : Button(h, { onPress: ConnectionsMessage.ClickedSignIn(), variant: "primary", size: "sm", busy: model.busy.includes(GATEWAY) }).children("Sign in to the gateway"),
                  ),
          }),
          problemAt(GATEWAY),
          AsyncResult.isFailure(status) ? h.div.class("px-4 pb-3").children(Button(h, { onPress: ConnectionsMessage.ClickedRetry(), size: "sm" }).children("Read again")) : null,
        ],
      }),
      linked
        ? Panel(h, {
            title: "Connected apps",
            icon: Cable,
            children: [
              AsyncResult.match(h.queries.inventory, {
                onInitial: () => ReadWaiting(h, "Reading connected apps"),
                onFailure: (failure) =>
                  ProblemOr(h, failure.cause, fix(GATEWAY), "The connected apps could not be read."),
                onSuccess: ({ value: inventory }) =>
                  inventory.apps.length === 0
                    ? EmptyState(h, { icon: Cable, title: "No apps yet", description: "Add one in the gateway." })
                    : h.div.class("divide-y divide-(--well-border)").children(
                        inventory.apps.map((app) => {
                          const requirements = h.queries.requirements.find((entry) => entry.args.app === app.id)?.result ?? AsyncResult.initial(true)
                          return h.section.key(app.id).attr("aria-label", app.name).children(
                            h.header.class("px-4 pt-3 text-body").children(app.name),
                            AsyncResult.match(requirements, {
                              onInitial: () => Note(h, "Loading…"),
                              onFailure: (failure) => ProblemOr(h, failure.cause, fix(app.id), "This app's accounts could not be read."),
                              onSuccess: ({ value }) =>
                                value.requirements.length === 0
                                  ? Note(h, "This app needs no account of yours.")
                                  : h.div.children(value.requirements.map((requirement) => AccountRow(app.id, requirement, inventory))),
                            }),
                          )
                        }),
                      ),
              }),
            ],
          })
        : null,
      ToolBindings(h, { props: { scope: h.props.scope } }),
      Dialog(h, {
        open: model.disconnecting !== null,
        title: `Disconnect ${model.disconnecting?.label ?? ""}?`,
        description: "Apps that use it stop working until you connect another.",
        onRequestOpen: ConnectionsMessage.RequestedCloseDisconnect(),
        onRequestClose: ConnectionsMessage.RequestedCloseDisconnect(),
        children: [],
        footer: [
          Button(h, { onPress: ConnectionsMessage.RequestedCloseDisconnect(), variant: "ghost", size: "sm" }).children("Cancel"),
          Button(h, { onPress: ConnectionsMessage.ConfirmedDisconnect(), variant: "destructive", size: "sm" }).children("Disconnect"),
        ],
      }),
    )
  },
})

export const ConnectionsPage = ConnectionsPageNoDeps.pipe(
  Component.provide([GetGatewayStatus.layer, GetInventory.layer, GetRequirements.layer, GetAccountDetail.layer, RetryConnectors.layer, ConnectionsCall.layer, ConnectionsFix.layer]),
  Component.provide([Connectors.layer]),
)
