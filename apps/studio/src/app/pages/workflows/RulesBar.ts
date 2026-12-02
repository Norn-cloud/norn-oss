import { Component, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"

import { catalogOf, lawHeadline, type Law } from "../../../lib/catalog.ts"
import { heldCountText, uniqueLaws } from "../../../lib/guarantees.ts"
import { rulesSummary, type RulesSummary } from "../../../lib/rules-summary.ts"
import { Scope } from "#domain/Account"
import type { CellError } from "#domain/Cell"
import { heldGroups, sectionOf, type Inbox } from "#domain/Inbox"
import { GetInbox } from "#queries/Inbox"
import { GetWorkspace } from "#queries/Workspace"
import { AppRoute } from "../../routes.ts"

export interface RulesWords {
  readonly state: string
  readonly note?: string
  readonly summary: RulesSummary
}

export const rulesWords = (laws: readonly Law[], inbox: AsyncResult.AsyncResult<Inbox, CellError>): RulesWords => {
  const unread = rulesSummary(laws, undefined, undefined)
  if (AsyncResult.isInitial(inbox)) return { state: "reading what they hold back", note: "Reading what the rules hold back…", summary: unread }
  if (AsyncResult.isSuccess(inbox)) {
    const summary = rulesSummary(laws, heldGroups(inbox.value), sectionOf(inbox.value, "held_back"))
    const state =
      summary.holding > 0 ? `${summary.partial ? "at least " : ""}${summary.holding} holding records back` : summary.clear ? "nothing held back" : "none listed holding records back"
    return summary.partial ? { summary, state, note: "The cell stopped at its scan bound, so these counts are lower bounds." } : { summary, state }
  }
  const found = AsyncResult.isFailure(inbox) ? errorOf(inbox) : undefined
  switch (found?._tag) {
    case "CellRefused":
      return { state: "what they hold back could not be read", note: `What the rules hold back could not be read: the cell refused it (${found.message}). The rules still apply.`, summary: unread }
    case "NotServed":
      return { state: "what they hold back is not served", note: "This cell does not serve what its rules hold back yet. The rules still apply.", summary: unread }
    default:
      return { state: "what they hold back could not be read", note: "What the rules hold back could not be read. The rules still apply; open Rules to retry.", summary: unread }
  }
}

const errorOf = (failure: AsyncResult.Failure<Inbox, CellError>): CellError | undefined => {
  for (const reason of failure.cause.reasons) if (reason._tag === "Fail") return reason.error
  return undefined
}

export const RulesBarMessage = UiSchema.TaggedEnum({
  ToggledRules: {},
})

export const RulesTickBarNoDeps = Html.component({
  name: "RulesTickBar",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({ open: Schema.Boolean }),
  message: RulesBarMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    inbox: {
      query: GetInbox,
      args: ({ queries }) => (AsyncResult.isSuccess(queries.workspace) && queries.workspace.value._tag === "Live" ? queries.workspace.value.scope : undefined),
    },
  },
}).make({
  init: () => ({ open: false }),
  update: ($, message) => RulesBarMessage.match(message, { ToggledRules: () => $.evolve({ open: (open) => !open }) }),
  view: (h, model) => {
    const workspace = h.queries.workspace
    if (!AsyncResult.isSuccess(workspace) || workspace.value._tag !== "Live") return h.span.class("hidden")
    const laws = uniqueLaws(catalogOf(workspace.value.artifacts).concepts)
    if (laws.length === 0) return h.span.class("hidden")
    const words = rulesWords(laws, h.queries.inbox)
    const { summary } = words
    const total = laws.length
    return h.div.class("relative inline-flex").children(
      h.button
        .attr("type", "button")
        .attr("aria-expanded", model.open ? "true" : "false")
        .attr("aria-label", `Rules: ${total}, ${words.state}`)
        .on("click", RulesBarMessage.ToggledRules())
        .class("inline-flex h-8 items-center gap-2 rounded-(--radius-search) px-2 text-meta text-muted-foreground outline-none hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring")
        .children(
          "Rules",
          h.span.attr("aria-hidden", "true").class("flex items-end gap-[2px]").children(
            Array.from({ length: Math.min(total, 24) }, (_, index) =>
              h.span.key(String(index)).class("h-3 w-[2px] rounded-full", index < summary.holding ? "bg-warning" : "bg-line"),
            ),
          ),
          h.span.class("tabular-nums").children(summary.holding > 0 ? `${heldCountText(summary.holding, summary.partial)}/${total}` : String(total)),
        ),
      model.open
        ? h.div.class("absolute end-0 top-9 z-50 flex w-80 flex-col gap-2 rounded-(--radius-popup) border border-(--panel-border) bg-popover p-3 text-body shadow-popup").children(
            h.div.class("text-foreground").children(`${total} ${total === 1 ? "rule" : "rules"} in this workspace`),
            words.note === undefined ? null : h.p.class("text-meta text-muted-foreground").children(words.note),
            h.ul.class("flex max-h-72 flex-col gap-1 overflow-auto").children(
              summary.rules.map(({ law, held, approximate }) =>
                h.li.key(law.id).class("flex items-start justify-between gap-3 text-meta").children(
                  h.span.attr("lang", law.titleLang ?? "en").class("min-w-0 text-foreground").children(lawHeadline(law)),
                  held > 0 ? h.span.class("shrink-0 text-warning tabular-nums").children(`${heldCountText(held, approximate)} held back`) : null,
                ),
              ),
            ),
            h.a.attr("href", AppRoute.Rules.href({})).class("text-meta text-link underline-offset-4 hover:underline").children("Open Rules"),
          )
        : null,
    )
  },
})

export const RulesTickBar = RulesTickBarNoDeps.pipe(Component.provide([GetWorkspace.layer, GetInbox.layer]))
