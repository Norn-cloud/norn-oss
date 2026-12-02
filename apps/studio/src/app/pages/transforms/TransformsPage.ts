import { Command, Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Blend, FileCheck2 } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords, Undecodable } from "#domain/Cell"
import type { Model } from "#domain/Model"
import { CompiledTransform, checkRequest, transformsOf } from "#domain/Transforms"
import { GetRecordedDefinitions } from "#queries/Model"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { NornHost, refusalError, unansweredError } from "#services/NornHost"
import { Badge, Button, EmptyState, Icon, PageHeader, Panel, ReadView, StatusChip } from "#ui"
import { modelOf, recordedArgs } from "../../components/ModelRead.ts"
import { ColumnList } from "../../features/transforms/TransformParts.ts"
import { AppRoute } from "../../routes.ts"

export const TransformsMessage = UiSchema.TaggedEnum({
  ClickedRetry: {},
  UpdatedQuery: { sql: Schema.String },
  ClickedCheck: {},
  ClickedClear: {},
  SucceededCheckQuery: { result: CompiledTransform },
  FailedCheckQuery: { reason: Schema.String },
})
export type TransformsMessage = typeof TransformsMessage.Type

export class CheckQuery extends Command.Service<CheckQuery>()("transforms/CheckQuery", {
  args: { scope: Scope, sql: Schema.String },
  success: TransformsMessage,
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, sql }) =>
        Effect.tryPromise({ try: (signal) => host.client(scope).post("/v1/transforms:compile", { body: checkRequest(sql), signal }), catch: unansweredError("Query checks") }).pipe(
          Effect.flatMap((result) =>
            result.kind === "refused"
              ? Effect.fail(refusalError(result))
              : Schema.decodeUnknownEffect(CompiledTransform)(result.document).pipe(Effect.mapError((issue) => new Undecodable({ what: "The query check", issue: String(issue) }))),
          ),
          Effect.match({
            onSuccess: (compiled) => TransformsMessage.SucceededCheckQuery({ result: compiled }),
            onFailure: (error) => TransformsMessage.FailedCheckQuery({ reason: cellErrorWords(error) }),
          }),
        )
    }),
  )
}

const liveScope = (workspace: AsyncResult.AsyncResult<{ readonly _tag: "Live"; readonly scope: Scope } | { readonly _tag: "Recorded" }, unknown>): Scope | undefined =>
  AsyncResult.isSuccess(workspace) && workspace.value._tag === "Live" ? workspace.value.scope : undefined

const Installed = <M>(h: Html.H<M>, model: Model) => {
  const transforms = transformsOf(model.artifacts)
  if (transforms.length === 0) {
    return h.div.class("rounded-(--radius-well) border border-line bg-card").children(
      EmptyState(h, {
        icon: Blend,
        title: "No transforms yet",
        description: "A transform turns loaded records into a checked dataset (a join, a total per week). Load records first, then define one in code with norn.transform.",
      }),
    )
  }
  return Panel(h, {
    title: "Installed",
    icon: Blend,
    action: [String(transforms.length)],
    children: [
      h.ul.class("flex flex-col p-1.5").children(
        transforms.map((transform) =>
          h.li.key(transform.id).children(
            h.a
              .attr("href", AppRoute.Transform.href({ params: { id: transform.id } }))
              .class("flex min-h-12 items-center gap-3 rounded-(--radius-row) px-3 py-2 text-body outline-none hover:bg-well-hover focus-visible:outline-2 focus-visible:outline-ring")
              .children(
                h.span.class("min-w-0 flex-1").children(
                  h.span.class("block text-foreground").children(transform.title),
                  h.span.class("block truncate font-mono text-meta text-muted-foreground").children(transform.id),
                  transform.inputs.length === 0
                    ? null
                    : h.span.class("flex flex-wrap items-center gap-1.5 pt-0.5 text-meta text-muted-foreground").children("reads", transform.inputs.map((input) => Badge(h).key(input).children(input))),
                ),
                h.span.attr("title", "Version").class("shrink-0 font-mono text-meta text-muted-foreground").children(transform.version),
              ),
          ),
        ),
      ),
    ],
  })
}

export const TransformsPageNoDeps = Html.component({
  name: "TransformsPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({ sql: Schema.String, checking: Schema.Boolean, result: Schema.NullOr(CompiledTransform), problem: Schema.NullOr(Schema.String) }),
  message: TransformsMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    recorded: { query: GetRecordedDefinitions, args: ({ queries }) => recordedArgs(queries.workspace) },
  },
  restore: (model) => ({ ...model, checking: false }),
}).make({
  init: () => ({ sql: "", checking: false, result: null, problem: null }),
  update: ($, message) =>
    TransformsMessage.match(message, {
      ClickedRetry: () => $.run(RetryWorkspace.make()),
      UpdatedQuery: ({ sql }) => $.evolve({ sql, result: null, problem: null }),
      ClickedCheck: () => {
        const scope = liveScope($.queries.workspace)
        if (scope === undefined || $.model.sql.trim() === "" || $.model.checking) return $.model
        return $.evolve({ checking: true, result: null, problem: null }).run(CheckQuery.make({ scope, sql: $.model.sql }))
      },
      ClickedClear: () => $.evolve({ sql: "", result: null, problem: null }),
      SucceededCheckQuery: ({ result }) => $.evolve({ checking: false, result }),
      FailedCheckQuery: ({ reason }) => $.evolve({ checking: false, problem: reason }),
    }),
  head: () => [Head.title("Transforms")],
  view: (h, model) => {
    const live = liveScope(h.queries.workspace) !== undefined
    return h.section.class("flex flex-col gap-4").children(
      PageHeader(h, { title: "Transforms", description: "Derived datasets the cell's checker admits: every column typed, every join declared, every row traced to the records it comes from." }),
      ReadView(h, modelOf(h.queries.workspace, h.queries.recorded), {
        label: "Reading transforms",
        onRetry: TransformsMessage.ClickedRetry(),
        describe: cellErrorWords,
        skeleton: "table",
        success: (loaded) => {
          const reads = transformsOf(loaded.artifacts)[0]?.inputs[0] ?? "namespace.Type"
          const output = model.result?.plan?.nodes.find((node) => node.id === model.result?.plan?.output)
          return [
            Installed(h, loaded),
            Panel(h, {
              title: "Check a query",
              icon: FileCheck2,
              children: [
                h.div.class("flex flex-col gap-3 p-3").children(
                  h.p.class("text-body text-muted-foreground").children("Write a query in the transform dialect. The cell's checker types it against the installed definitions, as it would a transform, and says why it refuses one. Nothing runs and nothing is installed."),
                  h.textarea
                    .attr("aria-label", "Query")
                    .attr("rows", "3")
                    .attr("spellcheck", "false")
                    .attr("placeholder", `SELECT t.id FROM "${reads}" t`)
                    .class("w-full rounded-(--radius-search) border border-input bg-background px-3 py-2 font-mono text-meta outline-none focus-visible:outline-2 focus-visible:outline-ring")
                    .value(model.sql)
                    .on("input", ({ value }) => TransformsMessage.UpdatedQuery({ sql: value })),
                  h.div.class("flex flex-wrap items-center gap-2").children(
                    Button(h, { onPress: TransformsMessage.ClickedCheck(), variant: "primary", size: "sm", disabled: model.sql.trim() === "" || !live, busy: model.checking }).children(model.checking ? "Checking…" : "Check"),
                    Button(h, { onPress: TransformsMessage.ClickedClear(), variant: "ghost", size: "sm", disabled: model.sql === "" }).children("Clear"),
                    live ? null : h.span.class("text-meta text-muted-foreground").children("Checking a query needs a connected cell."),
                  ),
                  model.problem === null ? null : h.p.attr("role", "alert").class("text-body text-destructive-text").children(model.problem),
                  model.result === null || model.result.admitted
                    ? null
                    : h.div.class("flex flex-col gap-1.5 border-t border-(--well-border) pt-3 text-body").children(
                        h.p.attr("role", "status").children(StatusChip(h, "danger").children("Refused")),
                        h.ul.attr("aria-label", "Why the query is refused").class("flex flex-col gap-1.5").children(
                          model.result.diagnostics.map((finding, at) =>
                            h.li.key(`${finding.code}/${at}`).children(
                              h.p.children(finding.message),
                              h.p.class("font-mono text-meta text-muted-foreground").children(`${finding.code}${finding.span === null ? "" : ` at ${finding.span.pointer}`}`),
                            ),
                          ),
                        ),
                      ),
                  model.result?.admitted === true && output !== undefined
                    ? h.div.class("flex flex-col gap-2 border-t border-(--well-border) pt-3").children(
                        h.p.attr("role", "status").class("flex flex-wrap items-center gap-2 text-body").children(
                          StatusChip(h, "success").children("Admitted"),
                          h.span.class("text-muted-foreground").children(`one row per ${output.grain.length === 0 ? "query" : output.grain.join(", ")}`),
                        ),
                        ColumnList(h, "Columns of the checked query", output),
                      )
                    : null,
                ),
              ],
            }),
          ]
        },
      }),
      live ? null : h.p.class("flex items-center gap-2 text-meta text-muted-foreground").children(Icon(h, Blend, { class: "size-3.5" }), "Recorded definitions: rows, lineage and plans need a connected cell."),
    )
  },
})

export const TransformsPage = TransformsPageNoDeps.pipe(Component.provide([GetWorkspace.layer, GetRecordedDefinitions.layer, RetryWorkspace.layer, CheckQuery.layer]))
