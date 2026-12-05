import type { Html } from "@effect/ui/html"

export interface SelectOption {
  readonly value: string
  readonly label: string
}

const FIELD = "h-9 w-full min-w-0 rounded-(--radius-search) border border-input bg-background px-3 text-body text-foreground shadow-control outline-none focus-visible:outline-2 focus-visible:outline-ring aria-invalid:border-destructive disabled:opacity-45 max-sm:min-h-[44px]"

export interface NativeSelectOptions<M> {
  readonly label: string
  readonly value: string
  readonly options: readonly SelectOption[]
  readonly onChange: (value: string) => M
  readonly invalid?: boolean
  readonly disabled?: boolean
  readonly hideLabel?: boolean
  readonly field?: string
}

export const NativeSelect = <M>(h: Html.H<M>, options: NativeSelectOptions<M>) =>
  h.label.attr("data-field", options.field ?? "").class("grid min-w-0 gap-1.5 text-body").children(
    h.span.class(options.hideLabel === true ? "sr-only" : options.invalid === true ? "text-meta text-destructive-text" : "text-meta text-muted-foreground").children(options.label),
    h.select
      .attr("aria-invalid", options.invalid === true ? "true" : "false")
      .class(FIELD)
      .disabled(options.disabled === true)
      .value(options.value)
      .on("change", ({ value }) => options.onChange(value))
      .children(options.options.map((option) => h.option.key(option.value).attr("value", option.value).children(option.label))),
  )

export interface TextInputOptions<M> {
  readonly label: string
  readonly value: string
  readonly onInput: (value: string) => M
  readonly type?: "text" | "date" | "search"
  readonly placeholder?: string
  readonly invalid?: boolean
  readonly disabled?: boolean
  readonly hideLabel?: boolean
  readonly field?: string
}

export const TextInput = <M>(h: Html.H<M>, options: TextInputOptions<M>) =>
  h.label.attr("data-field", options.field ?? "").class("grid min-w-0 gap-1.5 text-body").children(
    h.span.class(options.hideLabel === true ? "sr-only" : options.invalid === true ? "text-meta text-destructive-text" : "text-meta text-muted-foreground").children(options.label),
    h.input
      .attr("type", options.type ?? "text")
      .attr("placeholder", options.placeholder ?? "")
      .attr("aria-invalid", options.invalid === true ? "true" : "false")
      .class(FIELD)
      .disabled(options.disabled === true)
      .value(options.value)
      .on("input", ({ value }) => options.onInput(value)),
  )

export const TextArea = <M>(h: Html.H<M>, options: { readonly label: string; readonly value: string; readonly onInput: (value: string) => M; readonly placeholder?: string; readonly rows?: number }) =>
  h.textarea
    .attr("aria-label", options.label)
    .attr("placeholder", options.placeholder ?? "")
    .attr("rows", String(options.rows ?? 2))
    .attr("maxlength", "2000")
    .class("min-h-16 w-full resize-none bg-transparent px-3 py-2 text-body outline-none placeholder:text-muted-foreground")
    .value(options.value)
    .on("input", ({ value }) => options.onInput(value))

export const CheckToggle = <M>(h: Html.H<M>, options: { readonly label: string; readonly checked: boolean; readonly onToggle: (checked: boolean) => M }) =>
  h.label.class("flex items-center gap-1.5 text-body text-muted-foreground").children(
    h.input.attr("type", "checkbox").class("size-4 accent-(--chart-1)").checked(options.checked).on("change", ({ checked }) => options.onToggle(checked)),
    options.label,
  )

export interface ChoiceCardOption {
  readonly id: string
  readonly label: string
  readonly detail: string
  readonly recommended: boolean
}

export const ChoiceColumn = <M>(h: Html.H<M>, options: { readonly title: string; readonly field: string; readonly invalid: boolean; readonly options: readonly ChoiceCardOption[]; readonly selected: string | undefined; readonly onSelect: (id: string) => M }) =>
  h.fieldset.attr("data-field", options.field).class("flex w-64 shrink-0 flex-col gap-2").children(
    h.legend.class("pb-2 text-meta", options.invalid ? "text-destructive-text" : "text-muted-foreground").children(options.title),
    h.ol.class("relative flex flex-col gap-2 ps-4 before:absolute before:inset-y-5 before:start-0 before:w-px before:bg-line").children(
      options.options.map((option, index) => {
        const active = option.id === options.selected
        return h.li.key(option.id).class("relative before:absolute before:top-1/2 before:-start-4 before:h-px before:w-4 before:bg-line").children(
          h.button
            .attr("type", "button")
            .attr("aria-pressed", active ? "true" : "false")
            .on("click", options.onSelect(option.id))
            .class(
              "w-full rounded-(--radius-row) border bg-card px-3 py-2.5 text-start text-body outline-none transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring",
              active ? "border-(--chart-1) shadow-control ring-1 ring-(--chart-1)/40" : "border-(--panel-border) hover:bg-well-hover",
              options.selected !== undefined && !active && "text-muted-foreground",
            )
            .children(
              h.span.class("flex items-start gap-2.5").children(
                h.span.class("inline-flex size-6 shrink-0 items-center justify-center rounded-full font-mono text-meta ring-1 ring-inset", active ? "bg-(--chart-1) text-white ring-transparent" : "bg-card text-muted-foreground ring-line").children(String(index + 1)),
                h.span.class("flex min-w-0 flex-1 flex-col gap-0.5").children(
                  h.span.class("flex flex-wrap items-center gap-x-2").children(option.label, option.recommended ? h.span.class("text-meta text-success").children("Recommended") : null),
                  h.span.class("text-meta text-muted-foreground").children(option.detail),
                ),
              ),
            ),
        )
      }),
    ),
  )
