import { Button as KitButton } from "@effect/ui-kit"
import type { Html } from "@effect/ui/html"

import { Icon, type IconData } from "./Icon.ts"

export type ButtonVariant = "primary" | "outline" | "secondary" | "ghost" | "destructive"
export type ButtonSize = "xs" | "sm" | "md" | "lg"

const BASE =
  "inline-flex shrink-0 items-center justify-center gap-1.5 rounded-full border border-transparent text-body whitespace-nowrap transition-[color,background-color,border-color,box-shadow,transform] duration-150 outline-none select-none focus-visible:outline-2 focus-visible:outline-solid focus-visible:outline-offset-2 focus-visible:outline-ring active:translate-y-px data-disabled:pointer-events-none data-disabled:opacity-45"

const VARIANT: Readonly<Record<ButtonVariant, string>> = {
  primary: "bg-primary font-medium text-primary-foreground shadow-action hover:bg-action-hover",
  outline: "border-border bg-background text-foreground shadow-control hover:border-input hover:bg-surface-subtle aria-expanded:bg-surface-subtle dark:bg-card/80 dark:hover:bg-accent",
  secondary: "bg-secondary text-secondary-foreground hover:bg-accent aria-expanded:bg-accent",
  ghost: "text-foreground hover:bg-accent aria-expanded:bg-accent",
  destructive: "border-destructive/25 bg-destructive/10 text-destructive-text hover:border-destructive hover:bg-destructive hover:text-destructive-foreground",
}

const SIZE: Readonly<Record<ButtonSize, string>> = {
  xs: "h-6 px-2.5 text-meta",
  sm: "h-8 px-3.5 max-sm:min-h-[44px]",
  md: "h-9 px-4 max-sm:min-h-[44px]",
  lg: "h-10 px-5 max-sm:min-h-[44px]",
}

const ICON_SIZE: Readonly<Record<ButtonSize, string>> = { xs: "size-6", sm: "size-8", md: "size-9", lg: "size-10" }

export const buttonClass = (variant: ButtonVariant = "outline", size: ButtonSize = "md"): string => `${BASE} ${VARIANT[variant]} ${SIZE[size]}`

export interface ButtonOptions<M> {
  readonly onPress: M
  readonly variant?: ButtonVariant
  readonly size?: ButtonSize
  readonly disabled?: boolean
  readonly busy?: boolean
  readonly submit?: boolean
}

export const Button = <M>(h: Html.H<M>, options: ButtonOptions<M>) =>
  KitButton(h, {
    props: { disabled: options.disabled === true || options.busy === true, focusableWhenDisabled: options.busy === true, type: options.submit === true ? "submit" : "button" },
    onPress: options.onPress,
  })
    .class(buttonClass(options.variant, options.size))
    .attr("aria-busy", options.busy === true ? "true" : "false")

export const LinkButton = <M>(h: Html.H<M>, options: { readonly href: string; readonly variant?: ButtonVariant; readonly size?: ButtonSize }) =>
  h.a.attr("href", options.href).class(buttonClass(options.variant, options.size))

export interface IconButtonOptions<M> {
  readonly icon: IconData
  readonly label: string
  readonly onPress: M
  readonly variant?: ButtonVariant
  readonly size?: ButtonSize
  readonly disabled?: boolean
}

export const IconButton = <M>(h: Html.H<M>, options: IconButtonOptions<M>) =>
  KitButton(h, { props: { disabled: options.disabled === true }, onPress: options.onPress })
    .class(BASE, VARIANT[options.variant ?? "ghost"], ICON_SIZE[options.size ?? "md"], "max-sm:size-[44px]")
    .attr("aria-label", options.label)
    .attr("title", options.label)
    .children(Icon(h, options.icon))
