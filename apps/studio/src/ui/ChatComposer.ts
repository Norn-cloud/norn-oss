import type { View } from "@effect/ui"
import type { Html } from "@effect/ui/html"
import { ArrowUp, Square } from "lucide"

import { buttonClass } from "./Button.ts"
import { Icon } from "./Icon.ts"

export type ComposerStatus = "ready" | "submitted" | "streaming" | "error"

export const sendsOnEnter = (event: { readonly key: string; readonly shift: boolean; readonly composing: boolean }): boolean =>
  event.key === "Enter" && !event.shift && !event.composing

export interface ChatComposerOptions<M, L extends View.Children<M> = readonly [], F extends View.Children<M> = readonly []> {
  readonly label: string
  readonly placeholder?: string
  readonly value: string
  readonly status?: ComposerStatus
  readonly rows?: number
  readonly submitLabel?: string
  readonly submitText?: string
  readonly lead?: L
  readonly footer?: F
  readonly class?: string
  readonly groupClass?: string
  readonly onInput: (text: string) => M
  readonly onSubmit: M
  readonly onStop?: M
}

export const ChatComposer = <M, L extends View.Children<M> = readonly [], F extends View.Children<M> = readonly []>(
  h: Html.H<M>,
  options: ChatComposerOptions<M, L, F>,
) => {
  const status = options.status ?? "ready"
  const working = status === "submitted" || status === "streaming"
  const empty = options.value.trim() === ""
  const stopping = working && options.onStop !== undefined
  const rows = options.rows ?? 2
  const hasFooter = options.footer !== undefined
  const submitButton = stopping
    ? h.button
        .attr("type", "button")
        .attr("aria-label", "Stop")
        .on("click", options.onStop)
        .class(buttonClass("primary", options.submitText === undefined ? "sm" : "sm"), "rounded-full", options.submitText === undefined ? "size-8 px-0" : "h-8 px-3")
        .children(Icon(h, Square, { class: "size-3 fill-current" }), options.submitText === undefined ? null : "Stop")
    : h.button
        .attr("type", "submit")
        .attr("aria-label", options.submitLabel ?? "Send")
        .attr("disabled", empty || working ? "" : undefined)
        .class(buttonClass("primary", "sm"), "rounded-full", options.submitText === undefined ? "size-8 px-0" : "h-8 px-3")
        .children(Icon(h, ArrowUp, { class: "size-3.5" }), options.submitText === undefined ? null : options.submitText)

  const textarea = h.textarea
    .attr("data-slot", "input-group-control")
    .attr("aria-label", options.label)
    .attr("placeholder", options.placeholder)
    .attr("rows", String(rows))
    .class(
      "field-sizing-content min-h-0 max-h-48 min-w-0 flex-1 resize-none border-0 bg-transparent px-3 text-body text-foreground outline-none placeholder:text-muted-foreground",
      rows === 1 ? "py-2.5 max-sm:py-3" : "pt-2.5 pb-2",
    )
    .value(options.value)
    .on("input", ({ value }) => options.onInput(value))
    .on(
      "keydown",
      (event) => (sendsOnEnter(event) && !empty && !working ? options.onSubmit : undefined),
      { preventDefault: true },
    )

  return h.form
    .attr("aria-label", options.label)
    .on("submit", () => (empty || working ? undefined : options.onSubmit))
    .class("w-full", options.class)
    .children(
      h.div
        .attr("data-slot", "input-group")
        .attr("role", "group")
        .class(
          "relative flex w-full min-w-0 rounded-(--radius-composer) border border-input bg-card shadow-(--panel-shadow) transition-[border-color,box-shadow] duration-150 focus-within:border-ring focus-within:outline-2 focus-within:outline-ring",
          hasFooter ? "flex-col" : "items-center",
          options.groupClass,
        )
        .children(
          hasFooter
            ? [
                h.div.class("flex w-full min-w-0 items-start").children(
                  options.lead === undefined ? null : h.div.class("flex shrink-0 items-center ps-3 pt-2.5 text-muted-foreground").children(options.lead),
                  textarea,
                ),
                h.div.attr("data-slot", "input-group-addon").attr("data-align", "block-end").class("flex w-full items-center justify-between gap-2 px-3 pb-2.5 pt-0 text-meta text-muted-foreground").children(
                  h.div.class("flex min-w-0 flex-1 items-center gap-2").children(options.footer),
                  submitButton,
                ),
              ]
            : [
                options.lead === undefined ? null : h.div.attr("data-slot", "input-group-addon").attr("data-align", "inline-start").class("flex shrink-0 items-center ps-3 text-muted-foreground").children(options.lead),
                textarea,
                h.div.attr("data-slot", "input-group-addon").attr("data-align", "inline-end").class("flex shrink-0 items-center pe-2").children(submitButton),
              ],
        ),
    )
}
