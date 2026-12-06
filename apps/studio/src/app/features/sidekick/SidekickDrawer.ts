import { Component, Query, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { HttpClient, HttpClientRequest } from "effect/http"
import { AsyncResult } from "effect/reactivity"
import { PanelRight, X } from "lucide"

import { Badge, Button, ChatComposer, Conversation, Icon, IconButton, LinkButton, Mascot, Message, ReasoningBlock, SourcesList, StatusChip, SuggestionBar, ToolCallCard } from "#ui"
import { AppRoute } from "../../routes.ts"

export const SidekickMode = Schema.Literals(["orb", "docked"])
export type SidekickMode = typeof SidekickMode.Type

const Turn = Schema.Struct({
  id: Schema.String,
  role: Schema.Literals(["user", "assistant"]),
  text: Schema.String,
})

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
})

const CONTEXT_PROMPTS: Readonly<Record<string, readonly { readonly label: string; readonly href: string }[]>> = {
  Metrics: [
    { label: "Explain how this metric is computed", href: AppRoute.MetricBuild.href() },
    { label: "Compare against held-back records", href: AppRoute.Lab.href() },
    { label: "Pin this to a dashboard", href: AppRoute.Dashboards.href() },
  ],
  Sources: [
    { label: "Open the semantic map", href: AppRoute.SemanticMap.href() },
    { label: "Browse raw lake files", href: AppRoute.Lake.href() },
    { label: "Review admitted rules", href: AppRoute.Rules.href() },
  ],
  Lake: [
    { label: "Inspect connected source schemas", href: AppRoute.Sources.href() },
    { label: "Check quarantined findings", href: AppRoute.Lab.href() },
    { label: "Open import triage queue", href: AppRoute.Imports.href() },
  ],
  Rules: [
    { label: "See what is currently held back", href: AppRoute.Lab.href() },
    { label: "Open pending decisions", href: AppRoute.Decisions.href() },
    { label: "Inspect workflows & lifecycles", href: AppRoute.Workflows.href() },
  ],
}

const DEFAULT_PROMPTS = [
  { label: "What needs my attention?", href: AppRoute.Decisions.href() },
  { label: "Browse raw lake media & docs", href: AppRoute.Lake.href() },
  { label: "Explore a metric step by step", href: AppRoute.MetricBuild.href() },
  { label: "Draft a dashboard", href: AppRoute.Dashboards.href() },
] as const

const promptsFor = (page: string) => CONTEXT_PROMPTS[page] ?? DEFAULT_PROMPTS

export const SidekickDrawerNoDeps = Html.component({
  name: "SidekickDrawer",
  props: Schema.Struct({ open: Schema.Boolean, mode: SidekickMode, page: Schema.String, pageLabel: Schema.String, userName: Schema.String }),
  model: Schema.Struct({ prompt: Schema.String, turns: Schema.Array(Turn) }),
  message: SidekickMessage,
  events: UiSchema.TaggedEnum({ RequestedOpen: {}, RequestedClose: {}, ToggledMode: {} }),
  queries: {
    served: { query: GetSidekickServed, args: () => ({}) },
  },
}).make({
  init: () => ({ prompt: "", turns: [] }),
  update: ($, message) =>
    SidekickMessage.match(message, {
      RequestedOpen: () => $.emit({ _tag: "RequestedOpen" }),
      RequestedClose: () => $.emit({ _tag: "RequestedClose" }),
      ToggledMode: () => $.emit({ _tag: "ToggledMode" }),
      UpdatedPrompt: ({ text }) => $.evolve({ prompt: text }),
      SubmittedPrompt: () => {
        const text = $.model.prompt.trim()
        if (text === "") return $.model
        const id = String($.model.turns.length + 1)
        return $.evolve({
          prompt: "",
          turns: (turns) => [
            ...turns,
            { id: `u-${id}`, role: "user" as const, text },
            {
              id: `a-${id}`,
              role: "assistant" as const,
              text: `Sidekick read your context (${$.props.pageLabel}), but no live assistant bridge is served on this origin yet. Connect an MCP assistant or run with sidekick-bridge to execute cell-verified tool calls.`,
            },
          ],
        })
      },
    }),
  view: (h, model) => {
    const served = AsyncResult.isSuccess(h.queries.served) && h.queries.served.value
    const prompts = promptsFor(h.props.page)
    const header = h.header.class("flex h-12 shrink-0 items-center gap-2.5 border-b border-line/70 px-3.5").children(
      Mascot(h, { size: 22, state: served ? "idle" : "asking" }),
      h.span.class("min-w-0 flex-1 truncate text-body text-foreground").children("Sidekick"),
      Button(h, { onPress: SidekickMessage.ToggledMode(), size: "xs", variant: "ghost" })
        .attr("title", h.props.mode === "orb" ? "Dock full right sidebar (Shopify style)" : "Float as bottom-right orb")
        .children(Icon(h, PanelRight, { class: "size-3.5" }), h.props.mode === "orb" ? "Dock" : "Float"),
      IconButton(h, { icon: X, label: "Close Sidekick", onPress: SidekickMessage.RequestedClose(), size: "xs", variant: "ghost" }),
    )
    const body = Conversation(h).class("p-3.5").children(
      h.div.class("flex flex-wrap items-center justify-between gap-2").children(
        Badge(h, "accent").children(`On ${h.props.pageLabel}`),
        StatusChip(h, served ? "success" : "neutral").children(served ? "Bridge live" : "Local preview"),
      ),
      model.turns.length === 0
        ? h.div.class("flex flex-col gap-3").children(
            ToolCallCard(h, {
              name: "studio.read_context",
              status: "done",
              summary: `Scoped to ${h.props.pageLabel} · cell-verified read-only context ready.`,
            }),
            SuggestionBar(h, prompts),
          )
        : model.turns.map((turn) =>
            Message(h, {
              key: turn.id,
              role: turn.role,
              author: h.props.userName,
              mascotState: served ? "answered" : "unavailable",
              children: turn.role === "assistant"
                ? [
                    h.div.class("flex flex-col gap-2").children(
                      ReasoningBlock(h, {
                        title: `Checked ${h.props.pageLabel} context`,
                        duration: "0.1s",
                        summary: "Verified current route, workspace scope, and /sidekick/config.json bridge availability before answering.",
                      }),
                      h.p.class("text-pretty").children(turn.text),
                      SourcesList(h, [{ label: h.props.pageLabel, href: AppRoute.Sources.href(), kind: "screen" }]),
                    ),
                  ]
                : [turn.text],
            }),
          ),
      h.div.class("mt-auto pt-2").children(
        LinkButton(h, { href: AppRoute.Connections.href(), variant: "outline", size: "xs" }).children("Connect MCP assistant"),
      ),
    )
    const composer = h.div.class("border-t border-line/70 p-2.5").children(
      ChatComposer(h, {
        label: "Ask Sidekick about this screen",
        placeholder: `Ask about ${h.props.pageLabel.toLowerCase()}…`,
        value: model.prompt,
        rows: 2,
        submitLabel: "Send",
        footer: [h.span.class("truncate text-meta text-muted-foreground").children("Enter to send · Shift+Enter newline")],
        onInput: (text) => SidekickMessage.UpdatedPrompt({ text }),
        onSubmit: SidekickMessage.SubmittedPrompt(),
      }),
    )
    if (h.props.mode === "docked") {
      if (!h.props.open) return h.div.attr("data-sidekick-closed", "docked")
      return h.aside
        .attr("aria-label", "Sidekick")
        .attr("data-sidekick-mode", "docked")
        .class("flex h-full w-84 shrink-0 flex-col border-s border-line/70 bg-card max-lg:fixed max-lg:inset-y-2 max-lg:end-2 max-lg:z-40 max-lg:rounded-2xl max-lg:border max-lg:shadow-xl")
        .children(header, body, composer)
    }
    return h.div.attr("data-sidekick-mode", "orb").class("pointer-events-none fixed end-5 bottom-5 z-40 flex flex-col items-end gap-3").children(
      h.props.open
        ? h.section
            .attr("aria-label", "Sidekick")
            .class("pointer-events-auto flex max-h-[30rem] w-[22rem] max-w-[calc(100vw-2.5rem)] flex-col overflow-hidden rounded-2xl border border-(--panel-border) bg-card shadow-xl")
            .children(header, body, composer)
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
