import type { Html } from "@effect/ui/html"
import { Hammer } from "lucide"

import { EmptyState, LinkButton } from "#ui"
import { AppRoute } from "../routes.ts"

export const Rebuilding = <M>(h: Html.H<M>, title: string) =>
  h.section.attr("data-rebuilding", "").class("mx-auto w-full max-w-3xl pt-10").children(
    EmptyState(h, {
      icon: Hammer,
      title: `${title} is being rebuilt`,
      description: "This page moves to the new Studio and is not available in this build yet. Everything else keeps working.",
      action: [LinkButton(h, { href: AppRoute.Home.href(), size: "sm" }).children("Go home")],
    }),
  )
