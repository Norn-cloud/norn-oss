import { Command, Component, Query, Router, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { HttpClient, HttpClientRequest } from "effect/http"
import { AsyncResult } from "effect/reactivity"
import { ArrowRight, MessageSquare, ShieldCheck } from "lucide"

import { Button, Drawer, Icon, LinkButton, Panel, StatusChip } from "#ui"
import { AppRoute } from "../../routes.ts"

const ConfigBody = Schema.Struct({ sidekick: Schema.Number, socket: Schema.String })
const SidekickTag = Query.Tag("studio/SidekickConfig")

export class GetSidekickServed extends Query.Service<GetSidekickServed>()("studio/GetSidekickServed", {
  args: {},
  success: Schema.Boolean,
  error: Schema.Never,
  staleTime: "5 minutes",
  tags: [SidekickTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const http = yield* HttpClient.HttpClient
      return () =>
        HttpClientRequest.get("/sidekick/config.json").pipe(
          HttpClientRequest.setHeader("accept", "application/json"),
          http.execute,
          Effect.flatMap((response) => (response.status >= 200 && response.status < 300 ? response.json : Effect.succeed(null))),
          Effect.map((body) => {
            const decoded = Schema.decodeUnknownOption(ConfigBody)(body)
            return decoded._tag === "Some" && decoded.value.sidekick === 1 && decoded.value.socket === "/sidekick/ws"
          }),
          Effect.orElseSucceed(() => false),
        )
    }),
  )
}

const SidekickMessage = UiSchema.TaggedEnum({
  RequestedOpen: {},
  RequestedClose: {},
  UpdatedPrompt: { text: Schema.String },
  SubmittedPrompt: {},
  Navigated: {},
})

const SUGGESTIONS = [
  { label: "What needs my attention?", href: AppRoute.Decisions.href() },
  { label: "Which records are held back?", href: AppRoute.Lab.href() },
  { label: "Explore a metric step by step", href: AppRoute.MetricBuild.href() },
  { label: "Draft a dashboard with the assistant", href: AppRoute.Dashboards.href() },
] as const

export const SidekickDrawerNoDeps = Html.component({
  name: "SidekickDrawer",
  props: Schema.Struct({ open: Schema.Boolean }),
  model: Schema.Struct({ prompt: Schema.String }),
  message: SidekickMessage,
  events: UiSchema.TaggedEnum({ RequestedOpen: {}, RequestedClose: {} }),
  queries: {
    served: { query: GetSidekickServed, args: () => ({}) },
  },
}).make({
  init: () => ({ prompt: "" }),
  update: ($, message) =>
    SidekickMessage.match(message, {
      RequestedOpen: () => $.emit({ _tag: "RequestedOpen" }),
      RequestedClose: () => $.emit({ _tag: "RequestedClose" }),
      UpdatedPrompt: ({ text }) => $.evolve({ prompt: text }),
      SubmittedPrompt: () => {
        if ($.model.prompt.trim() === "") return $.model
        return $.evolve({ prompt: "" })
          .emit({ _tag: "RequestedClose" })
          .run(Router.push(AppRoute, AppRoute.Metrics({})).pipe(Command.map(() => SidekickMessage.Navigated())))
      },
      Navigated: () => $.model,
    }),
  view: (h, model) => {
    const served = AsyncResult.isSuccess(h.queries.served) && h.queries.served.value
    return Drawer(h, {
      key: "sidekick",
      open: h.props.open,
      title: "Sidekick",
      description: "Your scoped Norn assistant. Every read and action goes through the cell's own policy as you.",
      onRequestOpen: SidekickMessage.RequestedOpen(),
      onRequestClose: SidekickMessage.RequestedClose(),
      children: [
        h.div.class("flex flex-col gap-5").children(
          h.div.class("flex items-center justify-between gap-2 rounded-(--radius-row) border border-line bg-(--well) px-3 py-2 text-meta").children(
            h.span.class("inline-flex items-center gap-1.5 text-foreground").children(Icon(h, ShieldCheck, { class: "size-3.5 text-muted-foreground" }), "Bridge"),
            StatusChip(h, served ? "success" : "neutral").children(served ? "Connected (/sidekick/ws)" : "Not served on this origin"),
          ),
          Panel(h, {
            title: "Ask Norn",
            icon: MessageSquare,
            children: [
              h.form.class("flex flex-col gap-3 p-3").on("submit", SidekickMessage.SubmittedPrompt()).children(
                h.input
                  .attr("type", "search")
                  .attr("aria-label", "Ask Norn")
                  .attr("placeholder", "Ask a metric question or jump to a surface…")
                  .class("h-9 w-full rounded-(--radius-search) border border-input bg-background px-3 text-body text-foreground shadow-control outline-none focus-visible:outline-2 focus-visible:outline-ring")
                  .value(model.prompt)
                  .on("input", ({ value }) => SidekickMessage.UpdatedPrompt({ text: value })),
                h.div.class("flex justify-end").children(
                  Button(h, { onPress: SidekickMessage.SubmittedPrompt(), variant: "primary", size: "sm", submit: true, disabled: model.prompt.trim() === "" }).children("Open in Metrics"),
                ),
              ),
            ],
          }),
          Panel(h, {
            title: "Jump straight to",
            children: [
              h.ul.class("divide-y divide-line").children(
                SUGGESTIONS.map((item) =>
                  h.li.key(item.href).children(
                    h.a
                      .attr("href", item.href)
                      .class("flex min-h-10 items-center justify-between gap-2 px-3.5 py-2 text-body text-foreground transition-colors hover:bg-well-hover")
                      .children(h.span.children(item.label), Icon(h, ArrowRight, { class: "size-3.5 text-muted-foreground rtl:rotate-180" })),
                  ),
                ),
              ),
            ],
          }),
          h.div.class("flex flex-wrap gap-2").children(
            LinkButton(h, { href: AppRoute.Connections.href(), variant: "outline", size: "sm" }).children("Connect an external MCP assistant"),
          ),
        ),
      ],
    })
  },
})

export const SidekickDrawer = SidekickDrawerNoDeps.pipe(Component.provide([GetSidekickServed.layer]))
