import { Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { Compass } from "lucide"

import { EmptyState, LinkButton, Panel } from "#ui"
import { AppRoute } from "../routes.ts"

const NotFoundMessage = UiSchema.TaggedEnum({})

export const NotFoundPage = Html.component({
  name: "NotFoundPage",
  props: Schema.Struct({}),
  model: Schema.Struct({}),
  message: NotFoundMessage,
}).make({
  init: () => ({}),
  update: ($) => $.model,
  head: () => [Head.title("Page not found")],
  view: (h) =>
    h.section.attr("data-not-found", "").class("mx-auto flex w-full max-w-2xl flex-col gap-4 py-8").children(
      Panel(h, {
        title: "Not found",
        icon: Compass,
        children: [
          EmptyState(h, {
            icon: Compass,
            title: "This address does not match a Studio page",
            description: "Check the link or head back to Home or Sources.",
            action: [
              LinkButton(h, { href: AppRoute.Home.href(), variant: "primary", size: "sm" }).children("Back to Home"),
              LinkButton(h, { href: AppRoute.Sources.href(), variant: "outline", size: "sm" }).children("Open Sources"),
            ],
          }),
        ],
      }),
    ),
})
