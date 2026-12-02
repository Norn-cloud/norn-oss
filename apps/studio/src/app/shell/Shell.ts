import { Command, UiSchema } from "@effect/ui"
import { Html, HtmlHead, HtmlSubscription } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { HttpClient, HttpClientRequest } from "effect/http"
import { Languages, Menu as MenuIcon, Moon, Palette, PanelRight, Sun } from "lucide"

import { Account } from "#domain/Account"
import { SessionTag } from "#queries/Session"
import { Button, Drawer, Icon, IconButton, Mascot, Menu } from "#ui"
import { SidekickDrawer, SidekickMode } from "../features/sidekick/SidekickDrawer.ts"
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
  ToggledSidekickMode: {},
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

const RAIL_LINK = "flex size-10 items-center justify-center rounded-xl text-muted-foreground outline-none transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring aria-[current=page]:bg-foreground aria-[current=page]:text-background aria-[current=page]:shadow-control"
const SUB_PILL = "inline-flex h-8 shrink-0 items-center gap-1.5 rounded-full px-3 text-meta text-muted-foreground outline-none transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring aria-[current=page]:bg-foreground aria-[current=page]:text-background"
const MENU_LINK = "flex h-9 min-w-0 items-center gap-2.5 rounded-xl px-3 text-body text-muted-foreground outline-none transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring aria-[current=page]:bg-foreground aria-[current=page]:text-background max-sm:min-h-[44px]"

const isCurrent = (destination: Destination, page: string): boolean => owns(destination, page)

const firstOf = (applet: Applet): Destination | undefined => DESTINATIONS.find((destination) => destination.applet?.id === applet.id)

const initialsOf = (name: string): string =>
  name
    .trim()
    .split(/\s+/)
    .slice(0, 2)
    .map((part) => part[0] ?? "")
    .join("") || "N"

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
    sidekickMode: SidekickMode,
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
  init: () => ({ nav: false, account: false, skinMenu: false, sidekick: false, sidekickMode: "orb", skin: "luma", dir: "ltr", dark: null, systemDark: false, accountError: null }),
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
      ToggledSidekickMode: () => $.evolve({ sidekickMode: (mode) => (mode === "orb" ? "docked" : "orb"), sidekick: true }),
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
    const submenu = applet === undefined ? [] : DESTINATIONS.filter((destination) => destination.applet?.id === applet.id)
    const showSubnav = submenu.length > 1
    return h.div.class("flex min-h-svh gap-2.5 bg-sidebar p-2.5 text-foreground max-md:p-0").children(
      model.accountError !== null
        ? h.div.attr("role", "alert").class("fixed inset-x-0 top-0 z-50 flex items-center justify-center gap-3 bg-destructive px-4 py-2 text-body text-destructive-foreground").children(
            model.accountError,
            Button(h, { onPress: ShellMessage.ClickedDismissSignOutFailure(), size: "xs", variant: "secondary" }).children("Dismiss"),
          )
        : null,
      h.nav
        .attr("aria-label", "Applets")
        .class("sticky top-2.5 hidden h-[calc(100svh-1.25rem)] w-14 shrink-0 flex-col items-center gap-1 rounded-2xl border border-(--panel-border) bg-card py-2.5 shadow-(--panel-shadow) md:flex")
        .children(
          h.a
            .attr("href", AppRoute.Home.href())
            .attr("aria-label", "Norn Studio home")
            .class("mb-2 flex size-10 items-center justify-center rounded-xl bg-(--mascot-body) text-meta text-white shadow-control")
            .children("N"),
          global.map((destination) => RailLink(h, { href: destination.href, label: destination.label, icon: destination.icon, current: isCurrent(destination, page) })),
          h.div.class("my-1.5 h-px w-6 bg-line"),
          APPLETS.flatMap((candidate) => {
            const first = firstOf(candidate)
            return first === undefined ? [] : [RailLink(h, { href: first.href, label: candidate.label, icon: candidate.icon, current: applet?.id === candidate.id })]
          }),
          h.div.class("mt-auto flex flex-col items-center gap-1.5 pt-2").children(
            model.sidekickMode === "docked"
              ? h.button
                  .attr("type", "button")
                  .attr("aria-label", model.sidekick ? "Close Sidekick" : "Open Sidekick")
                  .attr("title", "Sidekick")
                  .on("click", model.sidekick ? ShellMessage.RequestedCloseSidekick() : ShellMessage.RequestedOpenSidekick())
                  .class("flex size-9 items-center justify-center rounded-xl text-muted-foreground transition-colors hover:bg-muted focus-visible:outline-2 focus-visible:outline-ring", model.sidekick && "bg-tone-violet/12")
                  .children(Mascot(h, { size: 22, state: model.sidekick ? "asking" : "idle" }))
              : null,
            IconButton(h, { icon: dark ? Sun : Moon, label: dark ? "Use light appearance" : "Use dark appearance", onPress: ShellMessage.ClickedScheme(), size: "sm", variant: "ghost" }),
            IconButton(h, { icon: Languages, label: model.dir === "ltr" ? "Switch to Arabic RTL" : "Switch to English LTR", onPress: ShellMessage.ClickedDirection(), size: "sm", variant: "ghost" }),
            Menu(h, {
              key: "skin",
              label: `Skin: ${model.skin}`,
              icon: Palette,
              compact: true,
              open: model.skinMenu,
              items: SKIN_ITEMS,
              onRequestOpen: ShellMessage.RequestedOpenSkin(),
              onRequestClose: ShellMessage.RequestedCloseSkin(),
              onPick: (value) => {
                const decoded = Schema.decodeUnknownOption(Skin)(value)
                return ShellMessage.PickedSkin({ skin: decoded._tag === "Some" ? decoded.value : "luma" })
              },
            }),
            Menu(h, {
              key: "account",
              label: initialsOf(h.props.account.user.name),
              compact: true,
              open: model.account,
              items: h.props.account.local === undefined
                ? [{ value: "sign-out", label: `Sign out (${h.props.account.user.name})` }]
                : h.props.account.local.accounts.map((account) => ({ value: account.as, label: account.as === h.props.account.local?.current ? `${account.label} (current)` : account.label })),
              onRequestOpen: ShellMessage.RequestedOpenAccount(),
              onRequestClose: ShellMessage.RequestedCloseAccount(),
              onPick: (value) => ShellMessage.PickedAccountAction({ value }),
            }),
          ),
        ),
      h.div.class("flex min-w-0 flex-1 flex-col overflow-hidden rounded-2xl border border-(--panel-border) bg-canvas shadow-(--panel-shadow) max-md:min-h-svh max-md:rounded-none max-md:border-0").children(
        showSubnav
          ? h.header.class("flex min-h-11 shrink-0 items-center gap-2 overflow-x-auto border-b border-line/70 bg-card px-4 py-1.5").children(
              h.span.class("md:hidden").children(IconButton(h, { icon: MenuIcon, label: "Open navigation", onPress: ShellMessage.RequestedOpenNav(), size: "sm", variant: "ghost" })),
              h.span.class("shrink-0 text-meta text-muted-foreground").children(applet?.label ?? "Studio"),
              h.span.attr("aria-hidden", "true").class("text-subtle-foreground").children("/"),
              h.nav.attr("aria-label", applet?.label ?? "Section").class("flex items-center gap-1").children(
                submenu.map((destination) =>
                  h.a
                    .key(destination.page)
                    .attr("href", destination.href)
                    .attr("aria-current", isCurrent(destination, page) ? "page" : "false")
                    .class(SUB_PILL)
                    .children(Icon(h, destination.icon, { class: "size-3.5" }), destination.label),
                ),
              ),
              model.sidekickMode === "docked" && !model.sidekick
                ? h.div.class("ms-auto").children(
                    Button(h, { onPress: ShellMessage.RequestedOpenSidekick(), size: "xs", variant: "outline" }).children(Icon(h, PanelRight, { class: "size-3.5" }), "Sidekick"),
                  )
                : null,
            )
          : h.div.class("flex items-center gap-2 border-b border-line/70 px-3 py-2 md:hidden").children(
              IconButton(h, { icon: MenuIcon, label: "Open navigation", onPress: ShellMessage.RequestedOpenNav(), size: "sm", variant: "ghost" }),
              h.span.class("text-body text-foreground").children(here?.label ?? "Studio"),
            ),
        h.main.attr("id", "main").class("min-w-0 flex-1 overflow-y-auto px-5 py-5 sm:px-7").children(h.slots.page),
      ),
      SidekickDrawer(h, {
        key: "sidekick",
        props: { open: model.sidekick, mode: model.sidekickMode, page, pageLabel: here?.label ?? "Studio" },
        onEmit: {
          RequestedOpen: () => ShellMessage.RequestedOpenSidekick(),
          RequestedClose: () => ShellMessage.RequestedCloseSidekick(),
          ToggledMode: () => ShellMessage.ToggledSidekickMode(),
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
