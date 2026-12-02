import { Command, UiSchema } from "@effect/ui"
import { Html, HtmlHead, HtmlSubscription } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { HttpClient, HttpClientRequest } from "effect/http"
import { Columns2, Languages, LogOut, Menu as MenuIcon, Moon, Palette, PanelLeftClose, PanelLeftOpen, Sun } from "lucide"

import { Account } from "#domain/Account"
import { SessionTag } from "#queries/Session"
import { Badge, Button, Drawer, Icon, IconButton, Mascot, Menu } from "#ui"
import { SidekickDrawer, SidekickMode } from "../features/sidekick/SidekickDrawer.ts"
import { AppRoute } from "../routes.ts"
import { APPLETS, DESTINATIONS, appletOf, destinationOf, owns, type Destination } from "./nav.ts"
import { PERSONAS, Persona, personaOf, visibleForPersona } from "./personas.ts"

export const Skin = Schema.Literals(["luma", "polar", "open", "glass"])
export type Skin = typeof Skin.Type

export const Direction = Schema.Literals(["ltr", "rtl"])
export type Direction = typeof Direction.Type

export const NavMode = Schema.Literals(["sidebar", "pills"])
export type NavMode = typeof NavMode.Type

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
  ToggledSubnav: {},
  ToggledNavMode: {},
  PickedSkin: { skin: Skin },
  PickedPersona: { persona: Persona },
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

const RAIL_LINK = "relative flex size-9 items-center justify-center rounded-full text-muted-foreground outline-none transition-colors hover:bg-foreground/6 hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring aria-[current=page]:bg-card aria-[current=page]:text-foreground aria-[current=page]:shadow-control"
const SUB_LINK = "flex h-8 min-w-0 items-center gap-2 rounded-lg px-2.5 text-meta text-muted-foreground outline-none transition-colors hover:bg-foreground/5 hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring aria-[current=page]:bg-foreground/7 aria-[current=page]:text-foreground"
const SUB_PILL = "inline-flex h-7 shrink-0 items-center gap-1.5 rounded-full px-3 text-meta text-muted-foreground outline-none transition-colors hover:bg-foreground/6 hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring aria-[current=page]:bg-foreground aria-[current=page]:text-background"
const MENU_LINK = "flex h-9 min-w-0 items-center gap-2.5 rounded-xl px-3 text-body text-muted-foreground outline-none transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring aria-[current=page]:bg-foreground aria-[current=page]:text-background max-sm:min-h-[44px]"

const isCurrent = (destination: Destination, page: string): boolean => owns(destination, page)

const RailLink = <M>(h: Html.H<M>, options: { readonly href: string; readonly label: string; readonly icon: Parameters<typeof Icon>[1]; readonly current: boolean }) =>
  h.a
    .key(options.href)
    .attr("href", options.href)
    .attr("aria-label", options.label)
    .attr("title", options.label)
    .attr("aria-current", options.current ? "page" : "false")
    .class(RAIL_LINK)
    .children(
      Icon(h, options.icon, { class: "size-[18px]" }),
      options.current ? h.span.attr("aria-hidden", "true").class("absolute top-1 end-1 size-1.5 rounded-full bg-tone-blue") : null,
    )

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

const SubNavList = <M>(h: Html.H<M>, page: string, destinations: readonly Destination[]) => {
  const groups = [...new Set(destinations.map((destination) => destination.group ?? ""))]
  return groups.map((group) =>
    h.div.key(group === "" ? "main" : group).class("flex flex-col gap-0.5").children(
      group === "" ? null : h.p.class("px-2.5 pt-3 pb-1 text-meta text-subtle-foreground first:pt-1").children(group),
      destinations
        .filter((destination) => (destination.group ?? "") === group)
        .map((destination) =>
          h.a
            .key(destination.page)
            .attr("href", destination.href)
            .attr("aria-current", isCurrent(destination, page) ? "page" : "false")
            .class(SUB_LINK)
            .children(Icon(h, destination.icon, { class: "size-3.5 shrink-0" }), h.span.class("truncate").children(destination.label)),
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
    subnavOpen: Schema.Boolean,
    navMode: NavMode,
    persona: Persona,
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
  init: () => ({ nav: false, account: false, skinMenu: false, sidekick: false, sidekickMode: "docked", subnavOpen: true, navMode: "sidebar", persona: "builder", skin: "luma", dir: "ltr", dark: null, systemDark: false, accountError: null }),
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
      ToggledSubnav: () => $.evolve({ subnavOpen: (open) => !open }),
      ToggledNavMode: () => $.evolve({ navMode: (mode) => (mode === "sidebar" ? "pills" : "sidebar") }),
      PickedSkin: ({ skin }) => $.evolve({ skin, skinMenu: false }),
      PickedPersona: ({ persona }) => $.evolve({ persona, account: false }),
      PickedAccountAction: ({ value }) => {
        if (value.startsWith("persona:")) {
          const decoded = Schema.decodeUnknownOption(Persona)(value.slice("persona:".length))
          return $.evolve({ account: false, persona: decoded._tag === "Some" ? decoded.value : $.model.persona })
        }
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
    const activePersona = personaOf(model.persona)
    const allowed = DESTINATIONS.filter((destination) => visibleForPersona(model.persona, destination))
    const global = allowed.filter((destination) => destination.applet === undefined)
    const submenu = applet === undefined ? [] : allowed.filter((destination) => destination.applet?.id === applet.id)
    const showSubnav = submenu.length > 1
    const showSidePane = showSubnav && model.navMode === "sidebar" && model.subnavOpen
    const showPillBar = showSubnav && model.navMode === "pills"
    const personaItems = PERSONAS.map((item) => ({
      value: `persona:${item.id}`,
      label: item.label,
      description: item.workspace,
      avatarSeed: item.avatarSeed,
      selected: item.id === model.persona,
    }))
    const accountItems = h.props.account.local === undefined
      ? [...personaItems, { value: "sign-out", label: "Sign out", icon: LogOut, separatorBefore: true }]
      : [
          ...h.props.account.local.accounts.map((account) => ({
            value: account.as,
            label: account.label,
            description: "Local dev principal",
            avatarSeed: account.label,
            selected: account.as === h.props.account.local?.current,
          })),
          ...personaItems.map((item, index) => (index === 0 ? { ...item, separatorBefore: true } : item)),
        ]
    return h.div.class("flex h-svh overflow-hidden bg-sidebar p-2 ps-0 text-foreground max-md:p-0").children(
      model.accountError !== null
        ? h.div.attr("role", "alert").class("fixed inset-x-0 top-0 z-50 flex items-center justify-center gap-3 bg-destructive px-4 py-2 text-body text-destructive-foreground").children(
            model.accountError,
            Button(h, { onPress: ShellMessage.ClickedDismissSignOutFailure(), size: "xs", variant: "secondary" }).children("Dismiss"),
          )
        : null,
      h.nav
        .attr("aria-label", "Applets")
        .class("hidden h-full w-13 shrink-0 flex-col items-center gap-1 py-2 md:flex")
        .children(
          h.a
            .attr("href", AppRoute.Home.href())
            .attr("aria-label", "Norn Studio home")
            .class("mb-2 flex size-8 items-center justify-center rounded-full bg-(--mascot-body) text-meta text-white shadow-control")
            .children("N"),
          global.map((destination) => RailLink(h, { href: destination.href, label: destination.label, icon: destination.icon, current: isCurrent(destination, page) })),
          h.div.class("my-1.5 h-px w-5 bg-line"),
          APPLETS.flatMap((candidate) => {
            const first = allowed.find((destination) => destination.applet?.id === candidate.id)
            return first === undefined ? [] : [RailLink(h, { href: first.href, label: candidate.label, icon: candidate.icon, current: applet?.id === candidate.id })]
          }),
          h.div.class("mt-auto flex flex-col items-center gap-1.5 pt-2").children(
            model.sidekickMode === "docked"
              ? h.button
                  .attr("type", "button")
                  .attr("aria-label", model.sidekick ? "Close Sidekick" : "Open Sidekick")
                  .attr("title", "Sidekick")
                  .on("click", model.sidekick ? ShellMessage.RequestedCloseSidekick() : ShellMessage.RequestedOpenSidekick())
                  .class("flex size-8 items-center justify-center rounded-full transition-colors hover:bg-foreground/6 focus-visible:outline-2 focus-visible:outline-ring", model.sidekick && "bg-tone-violet/14 shadow-control")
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
              items: SKIN_ITEMS.map((item) => ({ ...item, selected: item.value === model.skin })),
              onRequestOpen: ShellMessage.RequestedOpenSkin(),
              onRequestClose: ShellMessage.RequestedCloseSkin(),
              onPick: (value) => {
                const decoded = Schema.decodeUnknownOption(Skin)(value)
                return ShellMessage.PickedSkin({ skin: decoded._tag === "Some" ? decoded.value : "luma" })
              },
            }),
            Menu(h, {
              key: "account",
              label: `${activePersona.label} (${h.props.account.user.name})`,
              avatarSeed: model.persona === "builder" ? h.props.account.user.name : activePersona.avatarSeed,
              header: {
                title: h.props.account.user.name,
                subtitle: h.props.account.user.email,
                avatarSeed: h.props.account.user.name,
                sectionLabel: "Switch workspace view",
              },
              compact: true,
              open: model.account,
              items: accountItems,
              onRequestOpen: ShellMessage.RequestedOpenAccount(),
              onRequestClose: ShellMessage.RequestedCloseAccount(),
              onPick: (value) => ShellMessage.PickedAccountAction({ value }),
            }),
          ),
        ),
      h.div.class("flex min-w-0 flex-1 overflow-hidden rounded-2xl bg-canvas ring-1 ring-black/[0.06] shadow-[0_1px_2px_rgb(0_0_0/0.04),0_8px_24px_-8px_rgb(0_0_0/0.09)] dark:ring-white/[0.08] max-md:rounded-none max-md:ring-0 max-md:shadow-none").children(
        showSidePane
          ? h.aside
              .attr("aria-label", applet?.label ?? "Section")
              .attr("data-subnav", "open")
              .class("hidden h-full w-46 shrink-0 flex-col border-e border-line/60 bg-sidebar/35 p-2.5 md:flex")
              .children(
                h.div.class("flex h-8 shrink-0 items-center justify-between gap-1 px-2").children(
                  h.span.class("truncate text-meta text-muted-foreground").children(applet?.label ?? "Studio"),
                  h.div.class("flex items-center gap-0.5").children(
                    IconButton(h, { icon: Columns2, label: "Switch to top pills", onPress: ShellMessage.ToggledNavMode(), size: "xs", variant: "ghost" }),
                    IconButton(h, { icon: PanelLeftClose, label: "Collapse sidebar", onPress: ShellMessage.ToggledSubnav(), size: "xs", variant: "ghost" }),
                  ),
                ),
                h.nav.attr("aria-label", applet?.label ?? "Section").class("flex min-h-0 flex-1 flex-col gap-0.5 overflow-y-auto pt-1").children(SubNavList(h, page, submenu)),
                model.persona === "builder"
                  ? null
                  : h.div.class("mt-auto border-t border-line/60 pt-2.5 px-1").children(
                      Badge(h, "accent").class("w-full justify-center").children(activePersona.workspace),
                    ),
              )
          : null,
        h.div.class("flex min-w-0 flex-1 flex-col overflow-hidden").children(
          h.div.class("flex items-center gap-2 border-b border-line/70 px-3 py-2 md:hidden").children(
            IconButton(h, { icon: MenuIcon, label: "Open navigation", onPress: ShellMessage.RequestedOpenNav(), size: "sm", variant: "ghost" }),
            h.span.class("text-body text-foreground").children(here?.label ?? "Studio"),
          ),
          showPillBar
            ? h.header.class("hidden min-h-11 shrink-0 items-center gap-2 overflow-x-auto border-b border-line/60 px-5 py-1.5 sm:px-7 md:flex").children(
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
                h.div.class("ms-auto flex items-center gap-1.5").children(
                  IconButton(h, { icon: PanelLeftOpen, label: "Switch to sidebar", onPress: ShellMessage.ToggledNavMode(), size: "xs", variant: "ghost" }),
                ),
              )
            : showSubnav && !model.subnavOpen
              ? h.div.class("hidden items-center gap-2 px-5 pt-3 sm:px-7 md:flex").children(
                  Button(h, { onPress: ShellMessage.ToggledSubnav(), size: "xs", variant: "ghost" }).children(
                    Icon(h, PanelLeftOpen, { class: "size-3.5" }),
                    applet?.label ?? "Menu",
                  ),
                )
              : null,
          h.main.attr("id", "main").class("min-w-0 flex-1 overflow-y-auto px-5 py-5 sm:px-7").children(h.slots.page),
        ),
        model.sidekickMode === "docked"
          ? SidekickDrawer(h, {
              key: "sidekick-docked",
              props: { open: model.sidekick, mode: "docked", page, pageLabel: here?.label ?? "Studio", userName: h.props.account.user.name },
              onEmit: {
                RequestedOpen: () => ShellMessage.RequestedOpenSidekick(),
                RequestedClose: () => ShellMessage.RequestedCloseSidekick(),
                ToggledMode: () => ShellMessage.ToggledSidekickMode(),
              },
            })
          : null,
      ),
      model.sidekickMode === "orb"
        ? SidekickDrawer(h, {
            key: "sidekick-orb",
            props: { open: model.sidekick, mode: "orb", page, pageLabel: here?.label ?? "Studio", userName: h.props.account.user.name },
            onEmit: {
              RequestedOpen: () => ShellMessage.RequestedOpenSidekick(),
              RequestedClose: () => ShellMessage.RequestedCloseSidekick(),
              ToggledMode: () => ShellMessage.ToggledSidekickMode(),
            },
          })
        : null,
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
