import type { Html } from "@effect/ui/html"
import { Field as KitField, Input as KitInput } from "@effect/ui-kit"

const CONTROL = "h-9 w-full min-w-0 rounded-(--radius-search) border border-input bg-background px-3 text-body text-foreground shadow-control outline-none placeholder:text-muted-foreground focus-visible:outline-2 focus-visible:outline-ring aria-invalid:border-destructive max-sm:min-h-[44px]"

export const Input = <M>(h: Html.H<M>, options: { readonly value: string; readonly onUpdate: (value: string) => M }) =>
  KitInput(h, { props: { value: options.value }, onUpdate: ({ value }) => options.onUpdate(value) }).class(CONTROL)

export interface TextFieldOptions<M> {
  readonly key?: string
  readonly label: string
  readonly name: string
  readonly value: string
  readonly onUpdate: (value: string) => M
  readonly description?: string
  readonly error?: string
  readonly type?: "text" | "email" | "password" | "search"
  readonly placeholder?: string
  readonly disabled?: boolean
}

export const TextField = <M>(h: Html.H<M>, options: TextFieldOptions<M>) =>
  KitField(h, {
    ...(options.key === undefined ? {} : { key: options.key }),
    props: { invalid: options.error !== undefined, filled: options.value !== "", described: options.description !== undefined, disabled: options.disabled === true },
    view: (field) =>
      field.root(h.div.class("flex min-w-0 flex-col gap-1.5")).children(
        field.label(h.label.class("text-meta text-muted-foreground")).children(options.label),
        KitInput(h, { element: field.control(h.input), props: { value: options.value }, onUpdate: ({ value }) => options.onUpdate(value) })
          .class(CONTROL)
          .attr("name", options.name)
          .attr("type", options.type ?? "text")
          .attr("placeholder", options.placeholder ?? ""),
        options.description === undefined ? null : field.description(h.p.class("text-meta text-muted-foreground")).children(options.description),
        options.error === undefined ? null : field.error(h.p.class("text-meta text-destructive-text"))?.children(options.error),
      ),
  })

export const Form = <M>(h: Html.H<M>, onSubmit: M) => h.form.attr("novalidate", "").class("flex flex-col gap-4").on("submit", onSubmit)
