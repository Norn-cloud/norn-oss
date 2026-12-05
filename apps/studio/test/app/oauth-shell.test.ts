import { expect, test } from "bun:test"
import { HtmlScene } from "@effect/ui/html/testing"
import { Locator, Story } from "@effect/ui/testing"
import { Effect } from "effect"

import { SidekickDrawerNoDeps } from "../../src/app/features/sidekick/SidekickDrawer.ts"
import { OAuthConsentPageNoDeps, OAuthSignInPageNoDeps, nextUrl, signedQuery } from "../../src/app/pages/oauth/OAuthPage.ts"
import { Shell, ShellMessage } from "../../src/app/shell/Shell.ts"

const account = {
  user: { id: "u_1", name: "Ada", email: "ada@example.com" },
  organization: { id: "org_a", name: "Demo", role: "admin" },
  environmentId: "env_a",
}

test("oauth helpers keep only signed parameters and safe redirect targets", () => {
  expect(signedQuery("?client_id=c1&ba_param=client_id&sig=abc&extra=drop")).toBe("client_id=c1&ba_param=client_id&sig=abc")
  expect(signedQuery("?client_id=c1")).toBeUndefined()
  expect(nextUrl({ url: "https://claude.ai/callback?code=1" }, "https://studio.example")).toBe("https://claude.ai/callback?code=1")
  expect(nextUrl({ url: "javascript:alert(1)" }, "https://studio.example")).toBeNull()
})

test("oauth sign-in and consent reject expired queries and show workspace context when valid", () =>
  Effect.gen(function* () {
    const expired = yield* HtmlScene.make(OAuthSignInPageNoDeps, { search: "" })
    expired.expect(Locator.text("Link expired")).toExist()
    const consent = yield* HtmlScene.make(OAuthConsentPageNoDeps, { search: "?client_id=claude&ba_param=client_id&sig=ok&redirect_uri=https://claude.ai/cb" })
    consent
      .loaded("context", {
        requesterName: "Claude",
        requesterSite: "claude.ai",
        userEmail: "ada@example.com",
        organizationId: "org_a",
        organizationName: "Demo",
        approvalToken: "tok_1",
        error: null,
      })
      .expect(Locator.text("Allow Claude to use Norn?")).toExist()
      .expect(Locator.text("It will act as ada@example.com in Demo.")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("sidekick drawer reports bridge status honestly in both orb and docked modes", () =>
  Effect.gen(function* () {
    const orb = yield* HtmlScene.make(SidekickDrawerNoDeps, { open: true, mode: "orb", page: "Metrics", pageLabel: "Metrics", userName: "Ada" })
    orb.loaded("served", false).expect(Locator.text("Local preview")).toExist().expect(Locator.text("On Metrics")).toExist()
    const docked = yield* HtmlScene.make(SidekickDrawerNoDeps, { open: true, mode: "docked", page: "Sources", pageLabel: "Sources", userName: "Ada" })
    docked.loaded("served", true).expect(Locator.text("Bridge live")).toExist().expect(Locator.text("On Sources")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("shell switches skin, direction and sidekick mode cleanly", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(Shell, { page: "Home", account })
    expect(s.model.skin).toBe("luma")
    expect(s.model.dir).toBe("ltr")
    expect(s.model.sidekickMode).toBe("docked")
    s.send(ShellMessage.PickedSkin({ skin: "polar" }))
    expect(s.model.skin).toBe("polar")
    s.send(ShellMessage.ClickedDirection())
    expect(s.model.dir).toBe("rtl")
    s.send(ShellMessage.RequestedOpenSidekick())
    expect(s.model.sidekick).toBe(true)
    s.send(ShellMessage.ToggledSidekickMode())
    expect(s.model.sidekickMode).toBe("orb")
    expect(s.model.subnavOpen).toBe(true)
    s.send(ShellMessage.ToggledSubnav())
    expect(s.model.subnavOpen).toBe(false)
    expect(s.model.navMode).toBe("sidebar")
    s.send(ShellMessage.ToggledNavMode())
    expect(s.model.navMode).toBe("pills")
    expect(s.model.persona).toBe("builder")
    s.send(ShellMessage.PickedAccountAction({ value: "persona:cfo" }))
    expect(s.model.persona).toBe("cfo")
  }).pipe(Effect.scoped, Effect.runSync))

  test("sends on plain Enter and keeps Shift+Enter or IME composition as text", async () => {
    const { sendsOnEnter } = await import("#ui")
    expect(sendsOnEnter({ key: "Enter", shift: false, composing: false })).toBe(true)
    expect(sendsOnEnter({ key: "Enter", shift: true, composing: false })).toBe(false)
    expect(sendsOnEnter({ key: "Enter", shift: false, composing: true })).toBe(false)
    expect(sendsOnEnter({ key: "a", shift: false, composing: false })).toBe(false)
  })
