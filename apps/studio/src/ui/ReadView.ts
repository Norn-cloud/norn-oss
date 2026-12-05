import type { View } from "@effect/ui"
import type { Html } from "@effect/ui/html"
import { Cause, Option } from "effect"
import { AsyncResult } from "effect/reactivity"

import { Button } from "./Button.ts"
import { Skeleton } from "./Surface.ts"

export interface ReadViewOptions<M, A, E, C extends View.Children<M>> {
  readonly label: string
  readonly onRetry: M
  readonly describe: (error: E) => string
  readonly success: (value: A, waiting: boolean) => C
  readonly skeleton?: "lines" | "cards" | "table"
  readonly class?: string
}

const SKELETON = {
  lines: ["h-4 w-2/3", "h-4 w-full", "h-4 w-5/6"],
  cards: ["h-28 w-full rounded-(--radius-panel)", "h-28 w-full rounded-(--radius-panel)", "h-28 w-full rounded-(--radius-panel)"],
  table: ["h-9 w-full", "h-9 w-full", "h-9 w-full", "h-9 w-full"],
} as const

export const ReadWaiting = <M>(h: Html.H<M>, label: string, skeleton: "lines" | "cards" | "table" = "lines") =>
  h.div
    .attr("role", "status")
    .attr("aria-label", label)
    .class(skeleton === "cards" ? "grid gap-3 sm:grid-cols-3" : "flex flex-col gap-2")
    .children(SKELETON[skeleton].map((shape, index) => Skeleton(h, shape).key(String(index))), h.span.class("sr-only").children(`${label}…`))

export const ReadFailed = <M>(h: Html.H<M>, options: { readonly message: string; readonly onRetry: M }) =>
  h.div.attr("role", "alert").class("flex flex-wrap items-center gap-3 rounded-(--radius-well) border border-destructive/25 bg-destructive/5 px-4 py-3 text-body").children(
    h.p.class("min-w-0 flex-1 text-destructive-text").children(options.message),
    Button(h, { onPress: options.onRetry, variant: "outline", size: "sm" }).children("Retry"),
  )

export const ReadView = <M, A, E, C extends View.Children<M>>(h: Html.H<M>, result: AsyncResult.AsyncResult<A, E>, options: ReadViewOptions<M, A, E, C>) =>
  AsyncResult.match(result, {
    onInitial: () => ReadWaiting(h, options.label, options.skeleton),
    onFailure: (failure) =>
      ReadFailed(h, {
        message: Option.match(Cause.findErrorOption(failure.cause), { onNone: () => "Studio could not read this.", onSome: options.describe }),
        onRetry: options.onRetry,
      }),
    onSuccess: (success) => h.div.attr("aria-busy", success.waiting ? "true" : "false").class(options.class ?? "contents").children(options.success(success.value, success.waiting)),
  })
