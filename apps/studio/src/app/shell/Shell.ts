import { Command, UiSchema } from "@effect/ui"
import { Html, HtmlHead, HtmlSubscription } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { HttpClient, HttpClientRequest } from "effect/http"
import { Languages, Menu as MenuIcon, MessageSquare, Moon, Palette, Sun } from "lucide"

import { Account } from "#domain/Account"
import { SessionTag } from "#queries/Session"
import { Button, Drawer, Icon, IconButton, Menu } from "#ui"
import { SidekickDrawer } from "../features/sidekick/SidekickDrawer.ts"
import { AppRoute } from "../routes.ts"
import { APPLETS, DESTINATIONS, appletOf, destinationOf, owns, type Applet, type Destination } from "./nav.ts"

export const Skin = Schema.Literals(["luma", "polar", "open", "glass"])
export type Skin = typeof Skin.Type

export const Direction = Schema.Literals(["ltr", "rtl"])
export type Direction = typeof Direction.Type

const COMPACT_PAGES: ReadonlySet<string> = new Set(["Transforms", "Transform", "Canvas", "Workflows", "MetricBuild", "SemanticMap"])

export const ShellMessage = UiSchema.TaggedEnum({
  RequestedOpenNav: {},
  RequestedCloseNav: {},
  RequestedOpenAccount: {},
  RequestedCloseAccount: {},
  RequestedOpenSkin: {},
  RequestedCloseSkin: {},
  RequestedOpenSidekick: {},
  RequestedCloseSidekick: {},
  PickedSkin: { skin: Skin },
  PickedAccountAction: { value: Schema.String },
  ClickedScheme: {},
  ClickedDirection: {},
  ChangedSystemScheme: { dark: Schema.Boolean },
  SucceededSignOut: {},
  SwitchFailed: {},
  FailedSignOut: {},
  ClickedDismissSignOutFailure: {},
})

export class SignOut extends Command.Service<SignOut>()("studio/SignOut", {
  success: ShellMessage,
  invalidates: () => [SessionTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const http = yield* HttpClient.HttpClient
      return () =>
        HttpClientRequest.post("/api/auth/sign-out").pipe(
          HttpClientRequest.bodyJsonUnsafe({}),
          http.execute,
          Effect.map((response) => (response.status >= 200 && response.status < 300 ? ShellMessage.SucceededSignOut() : ShellMessage.FailedSignOut())),
          Effect.orElseSucceed(() => ShellMessage.FailedSignOut()),
        )
    }),
  )
}

export class SwitchLocalAccount extends Command.Service<SwitchLocalAccount>()("studio/SwitchLocalAccount", {
  args: { as: Schema.String },
  success: ShellMessage,
}) {
  static readonly layer = this.toLayer(Effect.gen(function* () {
    const http = yield* HttpClient.HttpClient
    return ({ as }) => HttpClientRequest.post("/api/local/account").pipe(
      HttpClientRequest.bodyJsonUnsafe({ as }),
      http.execute,
      Effect.map((response) => {
        if (response.status !== 200) return ShellMessage.SwitchFailed()
        location.reload()
        return ShellMessage.RequestedCloseAccount()
      }),
      Effect.orElseSucceed(() => ShellMessage.SwitchFailed()),
    )
  }))
}

const RAIL_LINK = "flex size-10 items-center justify-center rounded-(--radius-row) text-muted-foreground outline-none transition-colors hover:bg-sidebar-accent hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring aria-[current=page]:bg-card aria-[current=page]:text-foreground aria-[current=page]:shadow-control"
const MENU_LINK = "flex h-9 min-w-0 items-center gap-2.5 rounded-(--radius-row) px-3 text-body text-muted-foreground outline-none transition-colors hover:bg-well-hover hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring aria-[current=page]:bg-card aria-[current=page]:text-foreground aria-[current=page]:shadow-control max-sm:min-h-[44px]"

const isCurrent = (destination: Destination, page: string): boolean => owns(destination, page)

const firstOf = (applet: Applet): Destination | undefined => DESTINATIONS.find((destination) => destination.applet?.id === applet.id)

const RailLink = <M>(h: Html.H<M>, options: { readonly href: string; readonly label: string; readonly icon: Parameters<typeof Icon>[1]; readonly current: boolean }) =>
  h.a
    .key(options.href)
    .attr("href", options.href)
    .attr("aria-label", options.label)
    .attr("title", options.label)
    .attr("aria-current", options.current ? "page" : "false")
    .class(RAIL_LINK)
    .children(Icon(h, options.icon, { class: "size-[18px]" }))

const NavList = <M>(h: Html.H<M>, page: string, destinations: readonly Destination[]) => {
  const groups = [...new Set(destinations.map((destination) => destination.group ?? ""))]
  return groups.map((group) =>
    h.div.key(group === "" ? "main" : group).class("flex flex-col gap-0.5").children(
      group === "" ? null : h.p.class("px-3 pt-3 pb-1 text-meta text-subtle-foreground").children(group),
      destinations
        .filter((destination) => (destination.group ?? "") === group)
        .map((destination) =>
          h.a
            .key(destination.page)
            .attr("href", destination.href)
            .attr("aria-current", isCurrent(destination, page) ? "page" : "false")
            .class(MENU_LINK)
            .children(Icon(h, destination.icon, { class: "size-4" }), h.span.class("truncate").children(destination.label)),
        ),
    ),
  )
}

const darkOf = (model: { readonly dark: boolean | null; readonly systemDark: boolean }): boolean => model.dark ?? model.systemDark

const SKIN_ITEMS = [
  { value: "luma", label: "Luma" },
  { value: "polar", label: "Polar" },
  { value: "open", label: "Open" },
  { value: "glass", label: "Glass" },
] as const

export const Shell = Html.component({
  name: "Shell",
  props: Schema.Struct({ page: Schema.String, account: Account }),
  model: Schema.Struct({
    nav: Schema.Boolean,
    account: Schema.Boolean,
    skinMenu: Schema.Boolean,
    sidekick: Schema.Boolean,
    skin: Skin,
    dir: Direction,
    dark: Schema.NullOr(Schema.Boolean),
    systemDark: Schema.Boolean,
    accountError: Schema.NullOr(Schema.String),
  }),
  message: ShellMessage,
  slots: ["page"],
  restore: (model) => ({ ...model, nav: false, account: false, skinMenu: false, sidekick: false, accountError: null }),
}).make({
  init: () => ({ nav: false, account: false, skinMenu: false, sidekick: false, skin: "luma", dir: "ltr", dark: null, systemDark: false, accountError: null }),
  update: ($, message) =>
    ShellMessage.match(message, {
      RequestedOpenNav: () => $.evolve({ nav: true }),
      RequestedCloseNav: () => $.evolve({ nav: false }),
      RequestedOpenAccount: () => $.evolve({ account: true }),
      RequestedCloseAccount: () => $.evolve({ account: false }),
      RequestedOpenSkin: () => $.evolve({ skinMenu: true }),
      RequestedCloseSkin: () => $.evolve({ skinMenu: false }),
      RequestedOpenSidekick: () => $.evolve({ sidekick: true }),
      RequestedCloseSidekick: () => $.evolve({ sidekick: false }),
      PickedSkin: ({ skin }) => $.evolve({ skin, skinMenu: false }),
      PickedAccountAction: ({ value }) => {
        const next = $.evolve({ account: false, accountError: null })
        const local = $.props.account.local
        if (local === undefined) return next.run(SignOut.make())
        return local.current === value ? next : next.run(SwitchLocalAccount.make({ as: value }))
      },
      ClickedScheme: () => $.evolve({ dark: !darkOf($.model) }),
      ClickedDirection: () => $.evolve({ dir: (dir) => (dir === "ltr" ? "rtl" : "ltr") }),
      ChangedSystemScheme: ({ dark }) => $.evolve({ systemDark: dark }),
      SwitchFailed: () => $.evolve({ accountError: "Could not switch accounts. Reload and try again." }),
      SucceededSignOut: () => $.model,
      FailedSignOut: () => $.evolve({ accountError: "Sign-out did not complete. Try again." }),
      ClickedDismissSignOutFailure: () => $.evolve({ accountError: null }),
    }),
  subscriptions: () => [HtmlSubscription.onMediaQuery("(prefers-color-scheme: dark)", (dark) => ShellMessage.ChangedSystemScheme({ dark }))],
  head: ({ props, model }) => [
    ...(darkOf(model) ? [HtmlHead.htmlClass("dark")] : []),
    HtmlHead.htmlData("data-skin", model.skin),
    HtmlHead.htmlData("data-shell", "sidebar"),
    HtmlHead.htmlData("data-density", COMPACT_PAGES.has(props.page) ? "compact" : "comfortable"),
    HtmlHead.dir(model.dir),
    HtmlHead.lang(model.dir === "rtl" ? "ar" : "en"),
  ],
  view: (h, model) => {
    const page = h.props.page
    const dark = darkOf(model)
    const applet = appletOf(page)
    const here = destinationOf(page)
    const global = DESTINATIONS.filter((destination) => destination.applet === undefined)
    const submenu = applet === undefined ? global : DESTINATIONS.filter((destination) => destination.applet?.id === applet.id)
    return h.div.class("flex min-h-svh bg-sidebar text-foreground").children(
      model.accountError !== null
        ? h.div.attr("role", "alert").class("fixed inset-x-0 top-0 z-50 flex items-center justify-center gap-3 bg-destructive px-4 py-2 text-body text-destructive-foreground").children(
            model.accountError,
            Button(h, { onPress: ShellMessage.ClickedDismissSignOutFailure(), size: "xs", variant: "secondary" }).children("Dismiss"),
          )
        : null,
      h.nav.attr("aria-label", "Applets").class("sticky top-0 hidden h-svh w-16 shrink-0 flex-col items-center gap-1 py-3 md:flex").children(
        h.a.attr("href", AppRoute.Home.href()).attr("aria-label", "Norn Studio home").class("mb-3 flex size-10 items-center justify-center rounded-(--radius-row) bg-primary text-meta text-primary-foreground").children("N"),
        global.map((destination) => RailLink(h, { href: destination.href, label: destination.label, icon: destination.icon, current: isCurrent(destination, page) })),
        h.div.class("my-2 h-px w-6 bg-line"),
        APPLETS.flatMap((candidate) => {
          const first = firstOf(candidate)
          return first === undefined ? [] : [RailLink(h, { href: first.href, label: candidate.label, icon: candidate.icon, current: applet?.id === candidate.id })]
        }),
      ),
      h.aside.attr("aria-label", applet?.label ?? "Studio").class("sticky top-0 hidden h-svh w-60 shrink-0 py-3 pe-2 lg:block").children(
        h.div.class("flex h-full flex-col gap-1 overflow-y-auto rounded-(--radius-panel) bg-(--well) p-2").children(
          h.p.class("px-3 pt-1.5 pb-2 text-body text-foreground").children(applet?.label ?? "Studio"),
          NavList(h, page, submenu),
        ),
      ),
      h.div.class("flex min-w-0 flex-1 flex-col py-3 pe-3 max-md:p-0").children(
        h.div.class("flex min-h-[calc(100svh-1.5rem)] flex-1 flex-col overflow-hidden rounded-(--radius-panel) border border-(--panel-border) bg-canvas shadow-(--panel-shadow) max-md:min-h-svh max-md:rounded-none max-md:border-0").children(
          h.header.class("flex h-14 shrink-0 items-center gap-2 border-b border-line px-4").children(
            h.span.class("md:hidden").children(IconButton(h, { icon: MenuIcon, label: "Open navigation", onPress: ShellMessage.RequestedOpenNav(), size: "sm" })),
            h.nav.attr("aria-label", "Breadcrumb").class("flex min-w-0 flex-1 items-center gap-1.5 text-body").children(
              applet === undefined ? null : h.span.class("text-muted-foreground max-sm:hidden").children(applet.label),
              applet === undefined ? null : h.span.attr("aria-hidden", "true").class("text-subtle-foreground max-sm:hidden").children("/"),
              h.span.class("truncate text-foreground").children(here?.label ?? "Studio"),
            ),
            Button(h, { onPress: ShellMessage.RequestedOpenSidekick(), variant: "outline", size: "sm" }).children(Icon(h, MessageSquare, { class: "size-3.5" }), h.span.class("max-sm:hidden").children("Sidekick")),
            Menu(h, {
              key: "skin",
              label: model.skin,
              open: model.skinMenu,
              items: SKIN_ITEMS,
              onRequestOpen: ShellMessage.RequestedOpenSkin(),
              onRequestClose: ShellMessage.RequestedCloseSkin(),
              onPick: (value) => {
                const decoded = Schema.decodeUnknownOption(Skin)(value)
                return ShellMessage.PickedSkin({ skin: decoded._tag === "Some" ? decoded.value : "luma" })
              },
            }),
            IconButton(h, { icon: Languages, label: model.dir === "ltr" ? "Switch to Arabic RTL" : "Switch to English LTR", onPress: ShellMessage.ClickedDirection(), size: "sm" }),
            IconButton(h, { icon: dark ? Sun : Moon, label: dark ? "Use light appearance" : "Use dark appearance", onPress: ShellMessage.ClickedScheme(), size: "sm" }),
            Menu(h, {
              key: "account",
              label: h.props.account.user.name,
              open: model.account,
              items: h.props.account.local === undefined
                ? [{ value: "sign-out", label: "Sign out" }]
                : h.props.account.local.accounts.map((account) => ({ value: account.as, label: account.as === h.props.account.local?.current ? `${account.label} (current)` : account.label })),
              onRequestOpen: ShellMessage.RequestedOpenAccount(),
              onRequestClose: ShellMessage.RequestedCloseAccount(),
              onPick: (value) => ShellMessage.PickedAccountAction({ value }),
            }),
          ),
          h.main.attr("id", "main").class("min-w-0 flex-1 overflow-y-auto px-4 py-6 sm:px-8").children(h.slots.page),
        ),
      ),
      SidekickDrawer(h, {
        key: "sidekick",
        props: { open: model.sidekick },
        onEmit: {
          RequestedOpen: () => ShellMessage.RequestedOpenSidekick(),
          RequestedClose: () => ShellMessage.RequestedCloseSidekick(),
        },
      }),
      Drawer(h, {
        key: "nav",
        open: model.nav,
        title: "Navigation",
        onRequestOpen: ShellMessage.RequestedOpenNav(),
        onRequestClose: ShellMessage.RequestedCloseNav(),
        children: [
          h.nav.attr("aria-label", "Studio").class("flex flex-col gap-3").children(
            NavList(h, page, global),
            APPLETS.map((candidate) =>
              h.div.key(candidate.id).class("flex flex-col gap-0.5").children(
                h.p.class("px-3 pt-2 text-meta text-subtle-foreground").children(candidate.label),
                NavList(h, page, DESTINATIONS.filter((destination) => destination.applet?.id === candidate.id)),
              ),
            ),
          ),
          h.div.class("mt-4 flex items-center gap-2 border-t border-line pt-3 text-meta text-muted-foreground").children(
            Icon(h, Palette, { class: "size-3.5" }),
            `Skin: ${model.skin} · ${model.dir.toUpperCase()}`,
          ),
        ],
      }),
    )
  },
})

export const ShellLayers = [SignOut.layer, SwitchLocalAccount.layer] as const
