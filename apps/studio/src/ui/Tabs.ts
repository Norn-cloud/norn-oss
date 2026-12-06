import type { View } from "@effect/ui"
import type { Html } from "@effect/ui/html"
import { Tabs as KitTabs } from "@effect/ui-kit"

export interface TabSpec {
  readonly value: string
  readonly label: string
  readonly count?: string
  readonly disabled?: boolean
}

export interface TabsOptions<M, C extends View.Children<M>> {
  readonly key?: string
  readonly label: string
  readonly value: string
  readonly tabs: readonly TabSpec[]
  readonly onSelect: (value: string) => M
  readonly panel: (value: string) => C
}

export const Tabs = <M, C extends View.Children<M>>(h: Html.H<M>, options: TabsOptions<M, C>) =>
  KitTabs(h, {
    ...(options.key === undefined ? {} : { key: options.key }),
    props: { value: options.value, tabs: options.tabs.map(({ value, disabled }) => ({ value, disabled: disabled === true })) },
    onEmit: { Selected: ({ value }) => options.onSelect(String(value)) },
    view: (tabs) =>
      tabs.root(h.div.class("flex flex-col gap-3")).children(
        tabs.list(h.div.attr("aria-label", options.label).class("relative inline-flex w-fit items-center gap-1 rounded-full bg-muted p-1")).children(
          options.tabs.map((spec) =>
            tabs
              .tab({ element: h.button.key(spec.value).class("relative z-10 inline-flex h-8 items-center gap-1.5 rounded-full px-3.5 text-body text-muted-foreground outline-none transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring data-active:text-foreground data-disabled:opacity-45 max-sm:min-h-[44px]"), value: spec.value })
              .children(spec.label, spec.count === undefined ? null : h.span.class("text-meta text-muted-foreground tabular-nums").children(spec.count)),
          ),
          tabs.indicator(
            h.span
              .class("absolute z-0 rounded-full bg-card shadow-control transition-[left,width] duration-200 motion-reduce:transition-none")
              .style({ top: "var(--active-tab-top)", left: "var(--active-tab-left)", width: "var(--active-tab-width)", height: "var(--active-tab-height)" }),
          ),
        ),
        options.tabs.map((spec) => tabs.panel({ element: h.div.key(spec.value).class("outline-none"), value: spec.value })?.children(options.panel(spec.value))),
      ),
  })
