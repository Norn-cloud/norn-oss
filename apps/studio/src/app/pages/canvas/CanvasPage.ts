import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Network } from "lucide"

import { catalogOf } from "../../../lib/catalog.ts"
import type { Artifact } from "../../../lib/wire.ts"
import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { lifecyclesIn, refKey, type LifecycleRef } from "#domain/flows/LifecycleGraph"
import type { Workspace } from "#domain/Workspace"
import { CheckDefinitions, GetRecordedDefinitions } from "#queries/Flows"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { Button, EmptyState, PageHeader, ReadView } from "#ui"
import { LifecycleEditor } from "./LifecycleEditor.ts"

export const CanvasMessage = UiSchema.TaggedEnum({
  ClickedRetryWorkspace: {},
  ChoseLifecycle: { index: Schema.Number },
})

const namesOf = (artifacts: readonly Artifact[], ref: LifecycleRef): { readonly typeName: string | null; readonly fieldName: string | null } => {
  const concept = catalogOf(artifacts).byName.get(ref.objectType)
  return { typeName: concept?.title ?? null, fieldName: concept?.fields.find(({ id }) => id === ref.property)?.label ?? null }
}

export const CanvasPageNoDeps = Html.component({
  name: "CanvasPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({ chosen: Schema.Number }),
  message: CanvasMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    recorded: {
      query: GetRecordedDefinitions,
      args: ({ queries }) => (AsyncResult.isSuccess(queries.workspace) && queries.workspace.value._tag === "Recorded" ? {} : undefined),
    },
  },
}).make({
  init: () => ({ chosen: 0 }),
  update: ($, message) =>
    CanvasMessage.match(message, {
      ClickedRetryWorkspace: () => $.run(RetryWorkspace.make()),
      ChoseLifecycle: ({ index }) => $.evolve({ chosen: index }),
    }),
  head: () => [Head.title("Canvas")],
  view: (h, model) =>
    h.section.class("flex flex-col gap-6").children(
      PageHeader(h, { title: "Canvas", description: "Draw how a process moves. Every change is checked as you make it; saving asks the server, which checks again and decides." }),
      ReadView(h, h.queries.workspace, {
        label: "Reading definitions",
        onRetry: CanvasMessage.ClickedRetryWorkspace(),
        describe: cellErrorWords,
        skeleton: "cards",
        success: (workspace: Workspace) => {
          if (workspace._tag === "Recorded" && !AsyncResult.isSuccess(h.queries.recorded)) {
            return [
              ReadView(h, h.queries.recorded, {
                label: "Reading definitions",
                onRetry: CanvasMessage.ClickedRetryWorkspace(),
                describe: (error) => `The definitions could not be read: ${error.issue}`,
                success: () => [],
              }),
            ]
          }
          const artifacts = workspace._tag === "Live" ? workspace.artifacts : AsyncResult.isSuccess(h.queries.recorded) ? h.queries.recorded.value : []
          const found = lifecyclesIn(artifacts)
          const chosen = found[model.chosen] ?? found[0]
          return [
            h.div.attr("role", "group").attr("aria-label", "Lifecycles").class("flex flex-wrap gap-1.5").children(
              found.map((ref, index) =>
                Button(h, { onPress: CanvasMessage.ChoseLifecycle({ index }), variant: ref === chosen ? "primary" : "outline", size: "sm" })
                  .key(refKey(ref))
                  .attr("aria-pressed", ref === chosen ? "true" : "false")
                  .children(namesOf(artifacts, ref).typeName ?? ref.objectType),
              ),
            ),
            chosen === undefined
              ? h.div.class("rounded-(--radius-well) border border-line").children(EmptyState(h, { icon: Network, title: "No lifecycles", description: "No admitted definition declares a lifecycle yet." }))
              : LifecycleEditor(h, { key: refKey(chosen), props: { artifacts, lifecycle: chosen, ...namesOf(artifacts, chosen) } }),
          ]
        },
      }),
    ),
})

export const CanvasPage = CanvasPageNoDeps.pipe(Component.provide([GetWorkspace.layer, RetryWorkspace.layer, GetRecordedDefinitions.layer, CheckDefinitions.layer]))
