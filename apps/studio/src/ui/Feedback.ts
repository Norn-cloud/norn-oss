import type { View } from "@effect/ui"
import type { Html } from "@effect/ui/html"
import { ToastProvider, Tooltip as KitTooltip } from "@effect/ui-kit"

import { buttonClass } from "./Button.ts"

export interface TooltipOptions<M, T extends View.Children<M>> {
  readonly key?: string
  readonly open: boolean
  readonly text: string
  readonly onRequestOpen: M
  readonly onRequestClose: M
  readonly trigger: T
}

export const Tooltip = <M, T extends View.Children<M>>(h: Html.H<M>, options: TooltipOptions<M, T>) =>
  KitTooltip(h, {
    ...(options.key === undefined ? {} : { key: options.key }),
    props: { open: options.open, sideOffset: 6 },
    onEmit: { RequestedOpen: () => options.onRequestOpen, RequestedClose: () => options.onRequestClose },
    view: (tooltip) =>
      h.span.class("inline-flex").children(
        tooltip.trigger(h.button.attr("type", "button").class("inline-flex rounded-md outline-none focus-visible:outline-2 focus-visible:outline-ring")).children(options.trigger),
        tooltip.positioner(h.div.class("z-50")).children(
          tooltip.popup(h.div.class("max-w-xs rounded-(--radius-row) bg-foreground px-2.5 py-1.5 text-meta text-background shadow-popup")).children(options.text),
        ),
      ),
  })

const TONE = {
  success: "border-success/30",
  error: "border-destructive/40",
  loading: "border-(--panel-border)",
  default: "border-(--panel-border)",
} as const

const toneOf = (type: string | undefined): string => type === "success" ? TONE.success : type === "error" ? TONE.error : TONE.default

export const Toaster = <M, C extends View.Children<M>>(h: Html.H<M>, children: C) =>
  ToastProvider(h, {
    view: (toastProvider) =>
      h.div.class("contents").children(
        children,
        toastProvider.viewport(h.div.class("fixed end-4 bottom-4 z-50 flex w-[min(24rem,calc(100vw-2rem))] flex-col gap-2")).children(
          toastProvider.toasts.map((toast) =>
            toastProvider
              .root({ element: h.div.key(toast.id).class("flex items-start gap-3 rounded-(--radius-well) border bg-popover px-4 py-3 text-body shadow-popup", toneOf(toast.type)), toast })
              .children(
                h.div.class("min-w-0 flex-1 space-y-0.5").children(
                  toastProvider.title({ element: h.strong.class("block font-normal text-foreground"), toast }).children(toast.title ?? ""),
                  toast.description === undefined ? null : toastProvider.description({ element: h.p.class("text-meta text-muted-foreground"), toast }).children(toast.description),
                ),
                toastProvider.close({ element: h.button.class(buttonClass("ghost", "xs")), toast }).children("Dismiss"),
              ),
          ),
        ),
      ),
  })
