import { Command, Component, Query, Router, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { HttpClient, HttpClientRequest } from "effect/http"
import { AsyncResult } from "effect/reactivity"
import { ArrowRight, PanelRight, Send, X } from "lucide"

import { Badge, Button, Icon, IconButton, LinkButton, Mascot, StatusChip } from "#ui"
import { AppRoute } from "../../routes.ts"

export const SidekickMode = Schema.Literals(["orb", "docked"])
export type SidekickMode = typeof SidekickMode.Type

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
  ToggledMode: {},
  UpdatedPrompt: { text: Schema.String },
  SubmittedPrompt: {},
  Navigated: {},
})

const CONTEXT_PROMPTS: Readonly<Record<string, readonly { readonly label: string; readonly href: string }[]>> = {
  Metrics: [
    { label: "Explain how this metric is computed", href: AppRoute.MetricBuild.href() },
    { label: "Compare against held-back records", href: AppRoute.Lab.href() },
    { label: "Pin this to a dashboard", href: AppRoute.Dashboards.href() },
  ],
  Sources: [
    { label: "Open the semantic map", href: AppRoute.SemanticMap.href() },
    { label: "Inspect quarantined records", href: AppRoute.Lab.href() },
    { label: "Review admitted rules", href: AppRoute.Rules.href() },
  ],
  Rules: [
    { label: "See what is currently held back", href: AppRoute.Lab.href() },
    { label: "Open pending decisions", href: AppRoute.Decisions.href() },
    { label: "Inspect workflows & lifecycles", href: AppRoute.Workflows.href() },
  ],
}

const DEFAULT_PROMPTS = [
  { label: "What needs my attention?", href: AppRoute.Decisions.href() },
  { label: "Which records are held back?", href: AppRoute.Lab.href() },
  { label: "Explore a metric step by step", href: AppRoute.MetricBuild.href() },
  { label: "Draft a dashboard", href: AppRoute.Dashboards.href() },
] as const

const promptsFor = (page: string) => CONTEXT_PROMPTS[page] ?? DEFAULT_PROMPTS

export const SidekickDrawerNoDeps = Html.component({
  name: "SidekickDrawer",
  props: Schema.Struct({ open: Schema.Boolean, mode: SidekickMode, page: Schema.String, pageLabel: Schema.String }),
  model: Schema.Struct({ prompt: Schema.String }),
  message: SidekickMessage,
  events: UiSchema.TaggedEnum({ RequestedOpen: {}, RequestedClose: {}, ToggledMode: {} }),
  queries: {
    served: { query: GetSidekickServed, args: () => ({}) },
  },
}).make({
  init: () => ({ prompt: "" }),
  update: ($, message) =>
    SidekickMessage.match(message, {
      RequestedOpen: () => $.emit({ _tag: "RequestedOpen" }),
      RequestedClose: () => $.emit({ _tag: "RequestedClose" }),
      ToggledMode: () => $.emit({ _tag: "ToggledMode" }),
      UpdatedPrompt: ({ text }) => $.evolve({ prompt: text }),
      SubmittedPrompt: () => {
        if ($.model.prompt.trim() === "") return $.model
        return $.evolve({ prompt: "" })
          .run(Router.push(AppRoute, AppRoute.Metrics({})).pipe(Command.map(() => SidekickMessage.Navigated())))
      },
      Navigated: () => $.model,
    }),
  view: (h, model) => {
    const served = AsyncResult.isSuccess(h.queries.served) && h.queries.served.value
    const prompts = promptsFor(h.props.page)
    const content = h.div.class("flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-4").children(
      h.div.class("flex flex-wrap items-center justify-between gap-2").children(
        Badge(h, "accent").children(`On ${h.props.pageLabel}`),
        StatusChip(h, served ? "success" : "neutral").children(served ? "Bridge live" : "Not served on this origin"),
      ),
      h.div.class("flex flex-col gap-1.5").children(
        prompts.map((item) =>
          h.a
            .key(item.href)
            .attr("href", item.href)
            .class("flex min-h-9 items-center justify-between gap-2 rounded-xl border border-line/80 bg-background px-3 py-2 text-body text-foreground transition-colors hover:bg-muted/60")
            .children(h.span.class("truncate").children(item.label), Icon(h, ArrowRight, { class: "size-3.5 shrink-0 text-muted-foreground rtl:rotate-180" })),
        ),
      ),
      h.div.class("mt-auto pt-2").children(
        LinkButton(h, { href: AppRoute.Connections.href(), variant: "outline", size: "xs" }).children("Connect MCP assistant"),
      ),
    )
    const header = h.header.class("flex h-12 shrink-0 items-center gap-2.5 border-b border-line/80 px-3.5").children(
      Mascot(h, { size: 24, state: served ? "idle" : "asking" }),
      h.span.class("min-w-0 flex-1 truncate text-body text-foreground").children("Sidekick"),
      Button(h, { onPress: SidekickMessage.ToggledMode(), size: "xs", variant: "ghost" })
        .attr("title", h.props.mode === "orb" ? "Dock to side (Shopify style)" : "Float as orb (pet style)")
        .children(Icon(h, PanelRight, { class: "size-3.5" }), h.props.mode === "orb" ? "Dock" : "Float"),
      IconButton(h, { icon: X, label: "Close Sidekick", onPress: SidekickMessage.RequestedClose(), size: "xs", variant: "ghost" }),
    )
    const composer = h.form.class("flex items-center gap-2 border-t border-line/80 p-3").on("submit", SidekickMessage.SubmittedPrompt()).children(
      h.input
        .attr("type", "search")
        .attr("aria-label", "Ask Sidekick about this screen")
        .attr("placeholder", `Ask about ${h.props.pageLabel.toLowerCase()}…`)
        .class("h-9 min-w-0 flex-1 rounded-full border border-input bg-background px-3.5 text-body text-foreground outline-none focus-visible:outline-2 focus-visible:outline-ring")
        .value(model.prompt)
        .on("input", ({ value }) => SidekickMessage.UpdatedPrompt({ text: value })),
      Button(h, { onPress: SidekickMessage.SubmittedPrompt(), variant: "primary", size: "sm", submit: true, disabled: model.prompt.trim() === "" })
        .attr("aria-label", "Send")
        .children(Icon(h, Send, { class: "size-3.5" })),
    )
    if (h.props.mode === "docked") {
      if (!h.props.open) return h.div.attr("data-sidekick-closed", "docked")
      return h.aside
        .attr("aria-label", "Sidekick")
        .attr("data-sidekick-mode", "docked")
        .class("sticky top-2.5 flex h-[calc(100svh-1.25rem)] w-80 shrink-0 flex-col overflow-hidden rounded-2xl border border-(--panel-border) bg-card shadow-(--panel-shadow) max-lg:fixed max-lg:inset-y-2.5 max-lg:end-2.5 max-lg:z-40")
        .children(header, content, composer)
    }
    return h.div.attr("data-sidekick-mode", "orb").class("pointer-events-none fixed end-5 bottom-5 z-40 flex flex-col items-end gap-3").children(
      h.props.open
        ? h.section
            .attr("aria-label", "Sidekick")
            .class("pointer-events-auto flex max-h-[30rem] w-[22rem] max-w-[calc(100vw-2.5rem)] flex-col overflow-hidden rounded-2xl border border-(--panel-border) bg-card shadow-xl")
            .children(header, content, composer)
        : null,
      h.button
        .attr("type", "button")
        .attr("aria-label", h.props.open ? "Close Sidekick" : "Open Sidekick")
        .attr("aria-expanded", h.props.open ? "true" : "false")
        .attr("title", `Sidekick · ${h.props.pageLabel}`)
        .on("click", h.props.open ? SidekickMessage.RequestedClose() : SidekickMessage.RequestedOpen())
        .class("pointer-events-auto relative flex size-13 items-center justify-center rounded-full border border-(--mascot-body)/30 bg-card shadow-lg transition-transform hover:scale-105 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring")
        .children(
          Mascot(h, { size: 32, state: h.props.open ? "asking" : "idle" }),
          h.span.attr("aria-hidden", "true").class("absolute end-1 bottom-1 size-2.5 rounded-full ring-2 ring-card", served ? "bg-tone-green" : "bg-(--mascot-body)"),
        ),
    )
  },
})

export const SidekickDrawer = SidekickDrawerNoDeps.pipe(Component.provide([GetSidekickServed.layer]))
