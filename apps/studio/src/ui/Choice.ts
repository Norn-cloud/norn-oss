import type { Html } from "@effect/ui/html"
import { Combobox as KitCombobox, Menu as KitMenu, Select as KitSelect } from "@effect/ui-kit"
import { Check, ChevronDown, ChevronsUpDown } from "lucide"

import { buttonClass } from "./Button.ts"
import { Icon, type IconData } from "./Icon.ts"
import { SeedAvatar } from "./Identity.ts"

export interface Item {
  readonly value: string
  readonly label: string
  readonly description?: string
  readonly avatarSeed?: string
  readonly icon?: IconData
  readonly selected?: boolean
  readonly separatorBefore?: boolean
  readonly disabled?: boolean
}

const POSITIONER = "z-50 m-0 border-0 bg-transparent p-0 outline-none"
const POPUP = "min-w-[15rem] max-h-[min(34rem,var(--available-height,34rem))] overflow-auto rounded-2xl border border-line/80 bg-popover p-1.5 text-popover-foreground shadow-[0_6px_28px_-6px_rgb(0_0_0/0.14),0_1px_3px_rgb(0_0_0/0.06)] dark:shadow-[0_10px_34px_-6px_rgb(0_0_0/0.6)] data-starting-style:opacity-0 data-ending-style:opacity-0 transition-opacity duration-100"
const ITEM = "flex min-h-9 cursor-default items-center gap-2.5 rounded-xl px-2.5 py-1.5 text-body outline-none select-none data-highlighted:bg-muted data-disabled:opacity-45 max-sm:min-h-[44px]"
const FIELD = "inline-flex h-9 w-full min-w-0 items-center gap-2 rounded-(--radius-search) border border-input bg-background px-3 text-body text-foreground shadow-control outline-none focus-visible:outline-2 focus-visible:outline-ring data-disabled:opacity-45 max-sm:min-h-[44px]"

export interface MenuHeader {
  readonly title: string
  readonly subtitle?: string
  readonly avatarSeed?: string
  readonly sectionLabel?: string
}

export interface MenuOptions<M> {
  readonly key?: string
  readonly label: string
  readonly icon?: IconData
  readonly avatarSeed?: string
  readonly header?: MenuHeader
  readonly compact?: boolean
  readonly open: boolean
  readonly items: readonly Item[]
  readonly onRequestOpen: M
  readonly onRequestClose: M
  readonly onPick: (value: string) => M
}

export const Menu = <M>(h: Html.H<M>, options: MenuOptions<M>) =>
  KitMenu(h, {
    ...(options.key === undefined ? {} : { key: options.key }),
    props: {
      open: options.open,
      items: options.items.map(({ value, label, disabled }) => ({ value, label, disabled: disabled === true })),
      ...(options.compact === true ? { side: "inline-end" as const, align: "end" as const, sideOffset: 10 } : { sideOffset: 6 }),
    },
    onEmit: {
      RequestedOpen: () => options.onRequestOpen,
      RequestedClose: () => options.onRequestClose,
      Picked: ({ value }) => options.onPick(String(value)),
      Highlighted: () => undefined,
      RequestedQuery: () => undefined,
      Settled: () => undefined,
    },
    view: (menu) =>
      h.div.class("contents").children(
        options.compact === true
          ? menu
              .trigger({
                element: h.button
                  .attr("aria-label", options.label)
                  .attr("title", options.label)
                  .class(
                    options.avatarSeed !== undefined
                      ? "inline-flex size-8 shrink-0 items-center justify-center rounded-full outline-none transition-transform hover:scale-105 focus-visible:outline-2 focus-visible:outline-ring"
                      : options.icon === undefined
                        ? "inline-flex size-8 shrink-0 items-center justify-center rounded-full bg-tone-violet/14 text-meta text-tone-violet ring-1 ring-tone-violet/25 outline-none transition-colors hover:bg-tone-violet/20 focus-visible:outline-2 focus-visible:outline-ring"
                        : "inline-flex size-8 shrink-0 items-center justify-center rounded-xl text-muted-foreground outline-none transition-colors hover:bg-foreground/6 hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring",
                  ),
              })
              .children(
                options.avatarSeed !== undefined
                  ? SeedAvatar(h, options.avatarSeed, { size: 28 })
                  : options.icon === undefined
                    ? options.label
                    : Icon(h, options.icon, { class: "size-4" }),
              )
          : menu.trigger({ element: h.button.class(buttonClass("outline", "sm")) }).children(options.label, Icon(h, ChevronDown, { class: "size-3.5 text-muted-foreground" })),
        menu.positioner(h.div.class(POSITIONER)).children(
          menu.popup(h.div.class(POPUP)).children(
            options.header === undefined
              ? null
              : h.div.class("mb-1 border-b border-line/70 px-2.5 pt-2 pb-2.5").children(
                  h.div.class("flex items-center gap-2.5").children(
                    options.header.avatarSeed === undefined ? null : SeedAvatar(h, options.header.avatarSeed, { size: 30 }),
                    h.div.class("min-w-0 flex-1").children(
                      h.div.class("truncate text-body text-foreground").children(options.header.title),
                      options.header.subtitle === undefined ? null : h.div.class("truncate text-meta text-muted-foreground").children(options.header.subtitle),
                    ),
                  ),
                  options.header.sectionLabel === undefined ? null : h.div.class("pt-2.5 text-meta text-subtle-foreground").children(options.header.sectionLabel),
                ),
            options.items.map((item) =>
              h.div.key(item.value).class(item.separatorBefore === true ? "mt-1 border-t border-line/70 pt-1" : "").children(
                menu.item({ element: h.div.key(item.value).class(ITEM), value: item.value }).children(
                  item.avatarSeed !== undefined
                    ? SeedAvatar(h, item.avatarSeed, { size: 24 })
                    : item.icon !== undefined
                      ? Icon(h, item.icon, { class: "size-4 shrink-0 text-muted-foreground" })
                      : null,
                  h.span.class("min-w-0 flex-1").children(
                    h.span.class("block truncate text-body text-foreground").children(item.label),
                    item.description === undefined ? null : h.span.class("block truncate text-meta text-muted-foreground").children(item.description),
                  ),
                  item.selected === true ? Icon(h, Check, { class: "size-4 shrink-0 text-tone-blue" }) : null,
                ),
              ),
            ),
          ),
        ),
      ),
  })

export interface SelectOptions<M> {
  readonly key?: string
  readonly label: string
  readonly open: boolean
  readonly value: string | null
  readonly items: readonly Item[]
  readonly placeholder?: string
  readonly disabled?: boolean
  readonly onRequestOpen: M
  readonly onRequestClose: M
  readonly onPick: (value: string) => M
}

export const Select = <M>(h: Html.H<M>, options: SelectOptions<M>) =>
  KitSelect(h, {
    ...(options.key === undefined ? {} : { key: options.key }),
    props: { open: options.open, value: options.value, items: options.items.map(({ value, label, disabled }) => ({ value, label, disabled: disabled === true })), disabled: options.disabled === true },
    onEmit: {
      RequestedOpen: () => options.onRequestOpen,
      RequestedClose: () => options.onRequestClose,
      Picked: ({ value }) => options.onPick(String(value)),
      Settled: () => undefined,
    },
    view: (select) =>
      h.div.class("flex min-w-0 flex-col gap-1.5").children(
        select.label(h.div.class("text-meta text-muted-foreground")).children(options.label),
        select.trigger(h.button.class(FIELD, "justify-between")).children(
          select.value(h.span.class("truncate")),
          select.icon(h.span.class("text-muted-foreground")).children(Icon(h, ChevronsUpDown, { class: "size-3.5" })),
        ),
        select.positioner(h.div.class(POSITIONER)).children(
          select.popup(h.div.class(POPUP)).children(
            options.items.map((item) =>
              select.item({ element: h.div.key(item.value).class(ITEM), value: item.value }).children(
                select.itemText(h.div.class("min-w-0 flex-1 truncate")).children(item.label),
                select.itemIndicator({ element: h.span.class("text-foreground"), value: item.value })?.children(Icon(h, Check, { class: "size-3.5" })),
              ),
            ),
          ),
        ),
      ),
  })

export interface ComboboxOptions<M> {
  readonly key?: string
  readonly label: string
  readonly open: boolean
  readonly value: string | null
  readonly text: string
  readonly items: readonly Item[]
  readonly empty?: string
  readonly onRequestOpen: M
  readonly onRequestClose: M
  readonly onPick: (value: string | null) => M
  readonly onText: (text: string) => M
}

export const Combobox = <M>(h: Html.H<M>, options: ComboboxOptions<M>) =>
  KitCombobox(h, {
    ...(options.key === undefined ? {} : { key: options.key }),
    props: { open: options.open, value: options.value, inputValue: options.text, items: options.items.map(({ value, label, disabled }) => ({ value, label, disabled: disabled === true })) },
    onEmit: {
      RequestedOpen: () => options.onRequestOpen,
      RequestedClose: () => options.onRequestClose,
      Picked: ({ value }) => options.onPick(typeof value === "string" ? value : null),
      RequestedInputValue: ({ inputValue }) => options.onText(inputValue),
      Highlighted: () => undefined,
      Settled: () => undefined,
    },
    view: (combobox) =>
      h.div.class("flex min-w-0 flex-col gap-1.5").children(
        h.label.class("text-meta text-muted-foreground").children(options.label),
        combobox.inputGroup(h.div.class(FIELD, "pe-1")).children(
          combobox.input(h.input.class("min-w-0 flex-1 bg-transparent outline-none placeholder:text-muted-foreground").attr("aria-label", options.label)),
          combobox.trigger(h.button.class(buttonClass("ghost", "xs"), "w-6 px-0").attr("aria-label", `Show ${options.label}`)).children(Icon(h, ChevronsUpDown, { class: "size-3.5" })),
        ),
        combobox.positioner(h.div.class(POSITIONER)).children(
          combobox.popup(h.div.class(POPUP)).children(
            combobox.empty(h.div.class("px-2.5 py-2 text-meta text-muted-foreground")).children(options.empty ?? "Nothing matches"),
            combobox.list(h.div).children(
              combobox.items.map(({ label, value }) =>
                combobox.item({ element: h.div.key(String(value)).class(ITEM), value }).children(
                  h.span.class("min-w-0 flex-1 truncate").children(label),
                  combobox.itemIndicator({ element: h.span, value })?.children(Icon(h, Check, { class: "size-3.5" })),
                ),
              ),
            ),
          ),
        ),
      ),
  })
