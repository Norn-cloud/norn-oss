import { expect, test, type Page } from "@playwright/test"
import { readFileSync } from "node:fs"
import { devHost, packWorkspace, type Workspace } from "./pack-workspace.ts"


const shots = process.env.SHOTS
async function shoot(page: Page, name: string) {
  if (!shots) return
  for (const scheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme: scheme })
    await page.waitForTimeout(800)
    await page.screenshot({ path: `${shots}/${name}-${scheme}.png`, fullPage: true })
  }
  await page.emulateMedia({ colorScheme: "light" })
}

interface SeedCall { readonly actor: string; readonly action: string; readonly input: Record<string, unknown> }
const calls = JSON.parse(readFileSync(new URL("../../../registry/packs/supply-lab/seed/supply.calls.json", import.meta.url), "utf8")).calls as readonly SeedCall[]
const seeded = (action: string) => calls.filter((call) => call.action === action)
const CLERK = seeded("supply.movement.record")[0]!.actor
const ORDER = seeded("supply.po.create")[0]!

test.describe.configure({ mode: "serial" })
let lab: Workspace
test.beforeAll(async () => {
  test.skip(!devHost || Boolean(process.env.E2E_BASE), "needs the native dev host (NORN_DEV_HOST_BIN)")
  test.setTimeout(600_000)
  lab = await packWorkspace("supply-lab", [CLERK])
})
test.afterAll(async () => { await lab?.stop() })

async function open(page: Page, path: string) {
  await page.goto(`${lab.studio(CLERK)}${path}`)
  await expect(page.locator("[data-workspace-state]")).toContainText("Live")
}

test("data lab: every object type's quarantine is read and listed by type", async ({ page }) => {
  await open(page, "/lab")
  await expect(page.getByRole("heading", { name: "Data lab", level: 1 })).toBeVisible()
  const byType = page.getByRole("list", { name: "Quarantine by type" })
  await expect(byType.getByRole("link").first()).toBeVisible()
  await expect(byType.getByText("Reading", { exact: true })).toHaveCount(0, { timeout: 30_000 })
  await shoot(page, "data-lab")
})

test("time travel: a record the seed moved through its lifecycle scrubs back to its first version, shown as the cell stores it", async ({ page }) => {
  const id = String(ORDER.input["po_id"] ?? Object.values(ORDER.input)[0])
  await open(page, `/sources/supply.PurchaseOrder/${encodeURIComponent(id)}`)
  const travel = page.locator('[data-slot="as-of-scrubber"]')
  await expect(travel).toBeVisible({ timeout: 30_000 })
  await expect(travel.getByRole("button", { name: "Latest" })).toHaveAttribute("aria-pressed", "true")
  await travel.getByRole("slider").focus()
  await page.keyboard.press("Home")
  await expect(travel.getByRole("button", { name: "Latest" })).toHaveAttribute("aria-pressed", "false")
  const shown = page.locator('[data-slot="version-values"]')
  await expect(shown).toHaveAttribute("data-version", "1")
  await expect(shown.getByText("draft", { exact: true })).toBeVisible()
  await shoot(page, "time-travel")
})

test("in Arabic: the data lab and time travel read right to left", async ({ page }) => {
  await page.addInitScript(() => { try { localStorage.setItem("norn.studio.locale", "ar") } catch { return } })
  await open(page, "/lab")
  await expect(page.locator("html")).toHaveAttribute("dir", "rtl")
  await expect(page.getByRole("list", { name: "Quarantine by type" }).getByRole("link").first()).toBeVisible()
  await shoot(page, "data-lab-rtl")
  const id = String(ORDER.input["po_id"] ?? Object.values(ORDER.input)[0])
  await open(page, `/sources/supply.PurchaseOrder/${encodeURIComponent(id)}`)
  await expect(page.locator('[data-slot="as-of-scrubber"]')).toBeVisible({ timeout: 30_000 })
  await page.locator('[data-slot="as-of-scrubber"]').scrollIntoViewIfNeeded()
  await shoot(page, "time-travel-rtl")
})
