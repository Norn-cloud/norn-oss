import { Command, Component, Subscription, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Schema, Stream } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Cable, RefreshCw } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { countWords, declaresConnections, instantWords, type SourceConnection } from "#domain/Connections"
import { GetSourceConnections, RetrySourceConnections, SourceConnectionsTag } from "#queries/SourceConnections"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { CellPost } from "#services/CellPost"
import { Badge, Button, DataTable, EmptyState, Icon, Panel, ReadFailed, ReadWaiting, type Tone } from "#ui"
import { systemName } from "../../../lib/catalog.ts"
import { connectionStatus, watermarkText } from "../../../lib/format.ts"
import { UploadCsv } from "./UploadCsv.ts"

export const SourceConnectionsMessage = UiSchema.TaggedEnum({
  ClickedRetryWorkspace: {},
  ClickedRetry: {},
  ClickedSync: { id: Schema.String },
  CompletedSync: { id: Schema.String },
  FailedSync: { id: Schema.String, reason: Schema.String },
  Ticked: {},
})

export class SyncSource extends Command.Service<SyncSource>()("connections/SyncSource", {
  args: { scope: Scope, id: Schema.String },
  success: SourceConnectionsMessage,
  invalidates: () => [SourceConnectionsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const cell = yield* CellPost
      return ({ scope, id }) =>
        cell.post(scope, `/v1/sources/${encodeURIComponent(id)}:sync`, {}, "Syncing").pipe(
          Effect.match({
            onSuccess: () => SourceConnectionsMessage.CompletedSync({ id }),
            onFailure: (error) => SourceConnectionsMessage.FailedSync({ id, reason: cellErrorWords(error) }),
          }),
        )
    }),
  )
}

const TONE: Readonly<Record<"secondary" | "outline" | "destructive", Tone>> = { secondary: "success", outline: "neutral", destructive: "danger" }

const syncing = (connections: AsyncResult.AsyncResult<{ readonly records: readonly SourceConnection[] }, unknown>): boolean =>
  AsyncResult.isSuccess(connections) && connections.value.records.some(({ values }) => values.status === "syncing")

const Empty = <M>(h: Html.H<M>, scope: Scope) =>
  EmptyState(h, {
    icon: Cable,
    title: "No connections yet",
    description: "No system is connected to this cell yet. Upload a CSV to start, or ask an admin to connect a system.",
    action: [UploadCsv(h, { key: "empty", props: { scope } })],
  })

export const SourceConnectionsNoDeps = Html.component({
  name: "SourceConnections",
  props: Schema.Struct({ scope: Scope }),
  model: Schema.Struct({ syncing: Schema.Array(Schema.String), failures: Schema.Record(Schema.String, Schema.String) }),
  message: SourceConnectionsMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    connections: {
      query: GetSourceConnections,
      args: ({ props, queries }) => (AsyncResult.isSuccess(queries.workspace) && queries.workspace.value._tag === "Live" && declaresConnections(queries.workspace.value.artifacts) ? props.scope : undefined),
    },
  },
  restore: (model) => ({ ...model, syncing: [] }),
}).make({
  init: () => ({ syncing: [], failures: {} }),
  update: ($, message) =>
    SourceConnectionsMessage.match(message, {
      ClickedRetryWorkspace: () => $.run(RetryWorkspace.make()),
      ClickedRetry: () => $.run(RetrySourceConnections.make()),
      ClickedSync: ({ id }) =>
        $.model.syncing.includes(id)
          ? $.model
          : $.evolve({ syncing: (ids) => [...ids, id], failures: (failures) => Object.fromEntries(Object.entries(failures).filter(([key]) => key !== id)) }).run(SyncSource.make({ scope: $.props.scope, id })),
      CompletedSync: ({ id }) => $.evolve({ syncing: (ids) => ids.filter((entry) => entry !== id) }),
      FailedSync: ({ id, reason }) => $.evolve({ syncing: (ids) => ids.filter((entry) => entry !== id), failures: (failures) => ({ ...failures, [id]: reason }) }),
      Ticked: () => $.run(RetrySourceConnections.make()),
    }),
  subscriptions: ({ queries }) => (syncing(queries.connections) ? [Subscription.make("syncing", Stream.tick("3 seconds").pipe(Stream.drop(1), Stream.map(() => SourceConnectionsMessage.Ticked())))] : []),
  view: (h, model) => {
    const scope = h.props.scope
    const workspace = h.queries.workspace
    const installed = AsyncResult.isSuccess(workspace) ? workspace.value._tag === "Live" && declaresConnections(workspace.value.artifacts) : undefined
    return Panel(h, {
      title: "Connections",
      icon: Cable,
      action: [UploadCsv(h, { key: "panel", props: { scope } })],
      children: [
        AsyncResult.isFailure(workspace)
          ? h.div.class("p-3").children(ReadFailed(h, { message: "Couldn't check the cell's catalog.", onRetry: SourceConnectionsMessage.ClickedRetryWorkspace() }))
          : installed === undefined
            ? h.div.class("p-4").children(ReadWaiting(h, "Reading connections"))
            : !installed
              ? Empty(h, scope)
              : AsyncResult.match(h.queries.connections, {
                  onInitial: () => h.div.class("p-4").children(ReadWaiting(h, "Reading connections", "table")),
                  onFailure: (failure) => {
                    const error = failure.cause.reasons.flatMap((reason) => (reason._tag === "Fail" ? [reason.error] : []))[0]
                    if (error !== undefined && (error._tag === "NotServed" || (error._tag === "CellRefused" && error.status === 404))) {
                      return h.p.class("flex items-center gap-3 px-4 py-3 text-body").children(
                        Icon(h, Cable, { class: "size-4 text-muted-foreground" }),
                        h.span.children(h.span.class("block").children("No connections"), h.span.class("block text-meta text-muted-foreground").children("This cell has no source connections installed.")),
                      )
                    }
                    return h.div.class("p-3").children(ReadFailed(h, { message: error === undefined ? "Couldn't read the connections." : cellErrorWords(error), onRetry: SourceConnectionsMessage.ClickedRetry() }))
                  },
                  onSuccess: ({ value }) =>
                    value.records.length === 0
                      ? Empty(h, scope)
                      : DataTable(h, {
                          label: "Source connections",
                          rows: value.records,
                          rowKey: (connection) => connection.id,
                          rowHeight: 64,
                          columns: [
                            {
                              id: "connection",
                              header: "Connection",
                              width: "minmax(12rem,1.4fr)",
                              cell: (connection) =>
                                h.div.class("min-w-0").children(
                                  h.div.class("truncate").children(connection.values.label ?? connection.id),
                                  h.div.class("truncate text-meta text-muted-foreground").children(`${systemName(connection.values.system ?? "")} · `, h.bdi.attr("dir", "ltr").class("font-mono").children(connection.values.target ?? "")),
                                ),
                            },
                            {
                              id: "status",
                              header: "Status",
                              cell: (connection) => {
                                const status = connectionStatus(connection.values)
                                const failure = model.failures[connection.id]
                                return h.div.class("flex min-w-0 flex-col gap-0.5").children(
                                  Badge(h, TONE[status.variant]).children(status.label),
                                  status.note === null ? null : h.span.class("truncate text-meta text-muted-foreground").attr("title", status.note).children(status.note),
                                  status.error === null ? null : h.span.class("truncate text-meta text-destructive-text").attr("title", status.error.message ?? status.error.code).children(`${status.error.code}${status.error.message === null ? "" : `: ${status.error.message}`}`),
                                  failure === undefined ? null : h.span.attr("role", "alert").class("truncate text-meta text-destructive-text").attr("title", failure).children(failure),
                                )
                              },
                            },
                            {
                              id: "synced",
                              header: "Last sync",
                              hideBelow: "md",
                              cell: (connection) =>
                                connection.values.status === "syncing" ? `started ${instantWords(connection.values.last_sync_started_at)}` : instantWords(connection.values.last_sync_ended_at),
                            },
                            { id: "upto", header: "Up to", hideBelow: "md", cell: (connection) => h.span.attr("title", connection.values.watermark ?? "The source's own modified-since mark after the last sync").class("font-mono text-meta").children(watermarkText(connection.values.watermark)) },
                            { id: "read", header: "Read", width: "5rem", hideBelow: "sm", cell: (connection) => h.span.class("block text-end tabular-nums").children(countWords(connection.values.rows_read)) },
                            { id: "landed", header: "Landed", width: "5rem", hideBelow: "sm", cell: (connection) => h.span.class("block text-end tabular-nums").children(countWords(connection.values.rows_landed)) },
                            {
                              id: "quarantined",
                              header: "Quarantined",
                              width: "6rem",
                              hideBelow: "sm",
                              cell: (connection) => h.span.attr("title", connection.values.quarantine_reasons ?? "").class("block text-end tabular-nums").children(countWords(connection.values.rows_quarantined)),
                            },
                            {
                              id: "sync",
                              header: "",
                              width: "8rem",
                              cell: (connection) =>
                                connection.values.system !== "upload" && connectionStatus(connection.values).syncable
                                  ? Button(h, { onPress: SourceConnectionsMessage.ClickedSync({ id: connection.id }), size: "sm", busy: model.syncing.includes(connection.id) }).children(Icon(h, RefreshCw, { class: "size-3.5" }), "Sync now")
                                  : null,
                            },
                          ],
                        }),
                }),
      ],
    })
  },
})

export const SourceConnections = SourceConnectionsNoDeps.pipe(
  Component.provide([GetWorkspace.layer, GetSourceConnections.layer, RetrySourceConnections.layer, RetryWorkspace.layer, SyncSource.layer]),
  Component.provide([CellPost.layer]),
)
