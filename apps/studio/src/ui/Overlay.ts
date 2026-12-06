import type { View } from "@effect/ui"
import type { Html } from "@effect/ui/html"
import { Dialog as KitDialog, Drawer as KitDrawer } from "@effect/ui-kit"

import { buttonClass } from "./Button.ts"
import { Icon } from "./Icon.ts"
import { X } from "lucide"

export interface DialogOptions<M, C extends View.Children<M>, F extends View.Children<M>> {
  readonly key?: string
  readonly open: boolean
  readonly title: string
  readonly description?: string
  readonly trigger?: string
  readonly onRequestOpen: M
  readonly onRequestClose: M
  readonly children: C
  readonly footer?: F
}

const POPUP = "flex max-h-[min(90svh,44rem)] w-[min(32rem,calc(100vw-2rem))] flex-col gap-4 overflow-auto rounded-(--radius-popup) border border-(--panel-border) bg-popover p-5 text-popover-foreground shadow-popup data-starting-style:scale-95 data-starting-style:opacity-0 data-ending-style:scale-95 data-ending-style:opacity-0 transition-[scale,opacity] duration-150"

const CloseIcon = <M>(h: Html.H<M>) => Icon(h, X)

export const Dialog = <M, C extends View.Children<M>, F extends View.Children<M> = readonly []>(h: Html.H<M>, options: DialogOptions<M, C, F>) =>
  KitDialog(h, {
    ...(options.key === undefined ? {} : { key: options.key }),
    props: { open: options.open },
    onEmit: { RequestedOpen: () => options.onRequestOpen, RequestedClose: () => options.onRequestClose, Settled: () => undefined },
    view: (dialog) =>
      h.div.class("contents").children(
        options.trigger === undefined ? null : dialog.trigger(h.button.class(buttonClass("outline", "sm"))).children(options.trigger),
        dialog.portal(h.div)?.children(
          dialog.backdrop(h.div.class("fixed inset-0 bg-black/30 backdrop-blur-[2px] data-starting-style:opacity-0 data-ending-style:opacity-0 transition-opacity duration-150")),
          dialog.viewport(h.div.class("fixed inset-0 grid place-items-center p-4")).children(
            dialog.popup(h.div.class(POPUP)).children(
              h.div.class("flex items-start gap-3").children(
                h.div.class("min-w-0 flex-1 space-y-1").children(
                  dialog.title(h.h2.class("text-heading text-foreground")).children(options.title),
                  options.description === undefined ? null : dialog.description(h.p.class("text-body text-muted-foreground")).children(options.description),
                ),
                dialog.close(h.button.class(buttonClass("ghost", "sm"), "w-8 px-0").attr("aria-label", "Close")).children(CloseIcon(h)),
              ),
              h.div.class("min-w-0").children(options.children),
              options.footer === undefined ? null : h.div.class("flex flex-wrap justify-end gap-2 border-t border-line pt-4").children(options.footer),
            ),
          ),
        ),
      ),
  })

export interface DrawerOptions<M, C extends View.Children<M>> {
  readonly key?: string
  readonly open: boolean
  readonly title: string
  readonly description?: string
  readonly onRequestOpen: M
  readonly onRequestClose: M
  readonly children: C
}

export const Drawer = <M, C extends View.Children<M>>(h: Html.H<M>, options: DrawerOptions<M, C>) =>
  KitDrawer(h, {
    ...(options.key === undefined ? {} : { key: options.key }),
    props: { open: options.open, swipeDirection: "right" },
    onEmit: { RequestedOpen: () => options.onRequestOpen, RequestedClose: () => options.onRequestClose, Settled: () => undefined, Snapped: () => undefined },
    view: (drawer) =>
      h.div.class("contents").children(drawer.portal(h.div)?.children(
        drawer.backdrop(h.div.class("fixed inset-0 bg-black/25 data-starting-style:opacity-0 data-ending-style:opacity-0 transition-opacity duration-200")),
        drawer.viewport(h.div.class("fixed inset-y-0 end-0 flex")).children(
          drawer.popup(h.div.class("flex h-full w-[min(28rem,100vw)] flex-col gap-4 overflow-auto border-s border-(--panel-border) bg-popover p-5 shadow-sheet data-starting-style:translate-x-full data-ending-style:translate-x-full transition-transform duration-200 motion-reduce:transition-none")).children(
            h.div.class("flex items-start gap-3").children(
              h.div.class("min-w-0 flex-1 space-y-1").children(
                drawer.title(h.h2.class("text-heading text-foreground")).children(options.title),
                options.description === undefined ? null : drawer.description(h.p.class("text-body text-muted-foreground")).children(options.description),
              ),
              drawer.close(h.button.class(buttonClass("ghost", "sm"), "w-8 px-0").attr("aria-label", "Close")).children(CloseIcon(h)),
            ),
            drawer.content(h.div.class("min-w-0 flex-1")).children(options.children),
          ),
        ),
      )),
  })
