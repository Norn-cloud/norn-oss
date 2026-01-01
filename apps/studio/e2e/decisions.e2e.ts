import { expect, test, type Page } from "@playwright/test"
import { decisionCell } from "./decision-cell.ts"
import { session } from "./object-cell.ts"

// One test per row of the decisions inbox and run view's verb matrix (see the PR), plus each state.
// They use a stand-in for RUNS's decision and run routes; they skip on a stage that does not serve them.
// SHOTS=<dir> saves every state in light and dark for review.

const shots = process.env.SHOTS
async function shoot(page: Page, name: string) {
  if (!shots) return
  for (const scheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme: scheme })
    await page.waitForTimeout(400)
    await page.screenshot({ path: `${shots}/decisions-${name}-${scheme}.png` })
  }
  await page.emulateMedia({ colorScheme: "light" })
}

test.beforeEach(({ }, info) => { test.skip(Boolean(process.env.E2E_BASE), `${info.title}: uses the decision and run route stand-ins`) })

async function inbox(page: Page, options: Parameters<typeof decisionCell>[1] = {}) {
  await session(page)
  const cell = await decisionCell(page, options)
  await page.goto("/decisions")
  return cell
}

async function finishWatchedRun(page: Page, cell: Awaited<ReturnType<typeof decisionCell>>) {
  const id = new URL(page.url()).pathname.slice("/runs/".length)
  await expect.poll(() => cell.watchesRun(id)).toBe(true)
  cell.finishRun(id)
}

const list = (page: Page) => page.getByRole("list", { name: "Decisions waiting on you" }).getByRole("button")
const sheet = (page: Page) => page.getByRole("dialog")
// The sheet draws its first state at once and takes input once its expression engine is here.
const open = async (page: Page, text: string) => {
  await list(page).filter({ hasText: text }).click()
  await expect(sheet(page)).toBeVisible()
  await expect(page.locator("norn-decision-sheet .norn-sheet")).toHaveAttribute("data-engine", "ready", { timeout: 30_000 })
}

test("open: on a cold page the sheet shows its first state at once, without waiting for the expression engine", async ({ page }) => {
  await inbox(page)
  await expect(list(page).first()).toBeVisible()
  // Timed in the page: from the click to the sheet's first state, and to the engine taking input.
  await page.evaluate(() => {
    const marks: Record<string, number> = {}
    ;(window as unknown as { marks: typeof marks }).marks = marks
    document.addEventListener("click", () => { marks.click ??= performance.now() }, { capture: true })
    new MutationObserver(() => {
      const sheet = document.querySelector("norn-decision-sheet .norn-sheet")
      if (sheet?.hasAttribute("data-state")) marks.state ??= performance.now()
      if (sheet?.getAttribute("data-engine") === "ready") marks.ready ??= performance.now()
    }).observe(document.body, { subtree: true, childList: true, attributes: true })
  })
  await list(page).filter({ hasText: "Recount it?" }).click()
  await expect(page.locator("norn-decision-sheet .norn-sheet")).toHaveAttribute("data-state", "choosing", { timeout: 1_000 })
  await expect(page.locator("norn-decision-sheet .norn-sheet")).toHaveAttribute("data-engine", "ready", { timeout: 30_000 })
  const marks = await page.evaluate(() => (window as unknown as { marks: Record<string, number> }).marks)
  const firstState = Math.round(marks.state! - marks.click!)
  const ready = Math.round(marks.ready! - marks.click!)
  // performance.now() counts from navigation, so `marks.ready` is also when the engine arrived in the page.
  console.log(`sheet timing: click → first state ${firstState} ms; click → engine ready ${ready} ms; engine ready ${Math.round(marks.ready!)} ms after navigation`)
  test.info().annotations.push({ type: "timing", description: `first state ${firstState} ms; engine ready ${ready} ms` })
  // The bound that keeps the sheet from waiting on the engine again: its first state never waits for a compile.
  expect(firstState).toBeLessThan(1_000)
})

test("view: the inbox lists what waits on you, soonest deadline first, with the nav's count, risk, suggestion and countdown", async ({ page }) => {
  await inbox(page)
  await expect(list(page)).toHaveCount(3)
  await expect(list(page).nth(0)).toContainText("Release the held shipment")
  await expect(list(page).nth(0)).toContainText(/4[45] min left/)
  await expect(list(page).nth(0)).toContainText("High risk")
  await expect(list(page).nth(0)).toContainText("Suggested: Keep holding")
  await expect(list(page).nth(0)).toContainText("Restock gold · Ask manager") // a step with no label reads its id in words
  await expect(list(page).nth(1)).toContainText("Refund review · Approve refund") // a flow with no title likewise
  await expect(list(page).nth(2)).toContainText(/(6 days|5 days 23 h) left/)
  // The Inbox applet names its count on the rail, and its menu row shows it.
  await expect(page.getByRole("navigation", { name: "Applets" }).locator('a[href="/decisions"]')).toHaveAttribute("aria-label", "Inbox, 3 open")
  await expect(page.getByRole("navigation", { name: "Inbox menu" }).locator('a[href="/decisions"]')).toContainText("3")
  await shoot(page, "inbox")
})

test("view: a capped count reads as a lower bound; nothing waiting reads as such", async ({ page }) => {
  await inbox(page, { capped: true })
  await expect(page.getByText("500+ waiting on you")).toBeVisible()
  await expect(page.getByRole("navigation", { name: "Applets" }).locator('a[href="/decisions"]')).toHaveAttribute("aria-label", "Inbox, 500+ open")
  await expect(page.getByRole("navigation", { name: "Inbox menu" }).locator('a[href="/decisions"]')).toContainText("500+")
  await page.unrouteAll({ behavior: "ignoreErrors" })
  await inbox(page, { empty: true })
  await expect(page.getByText("Nothing waits on you")).toBeVisible()
  await shoot(page, "empty")
})

test("edit (decide): a low-risk choice is recorded at once, with its receipt under Details, and leaves the inbox", async ({ page }) => {
  const cell = await inbox(page)
  await open(page, "Recount it?")
  await sheet(page).getByLabel("Recount").check()
  await sheet(page).getByLabel(/^Note/).fill("Scale was recalibrated this morning.")
  await sheet(page).getByRole("button", { name: "Decide: Recount" }).click()
  await expect(sheet(page).getByRole("status")).toHaveText("Decided: Recount · by you")
  await expect(sheet(page)).toContainText("Scale was recalibrated this morning.")
  await sheet(page).getByText("Details").click()
  await expect(sheet(page).getByText("Commit")).toBeVisible()
  expect(JSON.parse(cell.calls.at(-1)!.body)).toMatchObject({ choice: "recount", note: "Scale was recalibrated this morning." })
  await shoot(page, "decided")
  await sheet(page).getByRole("button", { name: "Back to inbox" }).click()
  await expect(list(page)).toHaveCount(2)
})

test("edit (decide): a high-risk choice that starts an action confirms first; the run goes on and is read live", async ({ page }) => {
  const cell = await inbox(page)
  await open(page, "Release the held shipment")
  await expect(sheet(page).getByText("Suggested")).toBeVisible()
  await sheet(page).getByLabel("Release it").check()
  await sheet(page).getByRole("button", { name: "Decide: Release it" }).click()
  await expect(sheet(page).getByRole("alertdialog")).toContainText("This is a high-risk decision.")
  await shoot(page, "confirm")
  await sheet(page).getByRole("button", { name: "Back" }).click()
  await sheet(page).getByRole("button", { name: "Decide: Release it" }).click()
  await sheet(page).getByRole("button", { name: "Yes, release it" }).click()
  await expect(sheet(page).getByRole("status")).toHaveText("Decided: Release it · by you")
  const runRead = page.waitForResponse((response) => new URL(response.url()).pathname === "/api/host/v1/runs/run_restock_7")
  await sheet(page).getByRole("link", { name: "See the run go on" }).click()
  await expect(page).toHaveURL(/\/runs\/run_restock_7$/)
  expect(await (await runRead).json()).toMatchObject({ state: "awaiting_perform_release" })
  const steps = page.getByRole("list", { name: "Steps" }).getByRole("listitem")
  await expect(steps.nth(1)).toContainText("Done")
  await expect(steps.nth(2)).toContainText("Waiting on an executor")
  await expect(page.getByText("In progress", { exact: true })).toBeVisible()
  await expect(page.getByText("Live", { exact: true })).toBeVisible()
  await shoot(page, "run-executor")
  await finishWatchedRun(page, cell)
  // The run is read again while it works, until it succeeds.
  await expect(page.getByText("Succeeded")).toBeVisible({ timeout: 20_000 })
  await expect(page.getByText("Live", { exact: true })).toHaveCount(0)
  await shoot(page, "run-succeeded")
})

test("the race: another decider got there first; the sheet says who and when, and nothing of yours was sent", async ({ page }) => {
  const cell = await inbox(page)
  await open(page, "Release the held shipment")
  cell.resolveElsewhere("dec_UmVsZWFzZS1nb2xk", "Dana Reviewer", "hold")
  await sheet(page).getByLabel("Keep holding").check()
  await sheet(page).getByRole("button", { name: "Decide: Keep holding" }).click()
  await sheet(page).getByRole("button", { name: "Yes, keep holding" }).click() // high risk: every choice confirms
  await expect(sheet(page).getByRole("status")).toHaveText(/^Decided by Dana Reviewer at \d{2}:\d{2}( [AP]M)?: Keep holding$/)
  await expect(sheet(page)).toContainText("Nothing you chose was sent.")
  await shoot(page, "race")
  await sheet(page).getByRole("button", { name: "Back to inbox" }).click()
  await expect(list(page)).toHaveCount(2)
})

test("validate: an unevaluable decider law refuses either answer and explains why", async ({ page }) => {
  const cell = await inbox(page)
  await open(page, "Refund 1,240.00 USD")
  await sheet(page).getByLabel("Approve").check()
  await sheet(page).getByLabel(/^Note/).fill("x".repeat(501))
  await sheet(page).getByRole("button", { name: "Decide: Approve" }).click()
  await sheet(page).getByRole("button", { name: "Yes, approve" }).click()
  // The cell checks the decider law before validating the note.
  const approve = sheet(page).locator('[data-option="approve"]')
  await expect(approve.getByRole("status")).toContainText("the decider law is not satisfied")
  await expect(approve.getByRole("status")).toContainText("this decision names a law the cell cannot evaluate for the caller")
  // #1520: decision-sheet law refusals render the 3-step Request / Check / Result panel
  // with the unevaluated verdict and server Decided at stamp from the served envelope.
  const slot = approve.locator('[data-refusal="disclosed"]')
  await expect(slot.getByRole("region", { name: "The request" })).toContainText("Approve")
  await expect(slot.getByRole("region", { name: "The check" }).locator('[data-verdict="not-evaluated"]')).toHaveText("Not evaluated")
  await expect(slot.getByRole("region", { name: "The result" })).toContainText("Decided at")
  await expect(approve.locator("ui-radio")).toHaveAttribute("disabled", "")
  // The refused choice is cleared: nothing is picked, and Decide waits for another option.
  await expect(approve.getByRole("radio")).not.toBeChecked()
  await expect(sheet(page).getByRole("button", { name: "Decide", exact: true })).toBeDisabled()
  await shoot(page, "refused")
  // A host's keys pick through the machine, as a click does: the refused option and an unknown one are not picked.
  const choose = (option: string) => page.locator("norn-decision-sheet").evaluate((element, id) => (element as HTMLElement & { choose(id: string): boolean }).choose(id), option)
  expect(await choose("approve")).toBe(false)
  expect(await choose("nope")).toBe(false)
  await expect(sheet(page).getByRole("button", { name: "Decide", exact: true })).toBeDisabled()
  expect(await choose("reject")).toBe(true)
  await expect(sheet(page).locator('[data-option="reject"]').getByRole("radio")).toBeChecked()
  await expect(sheet(page).getByRole("button", { name: "Decide: Reject" })).toBeEnabled()
  await sheet(page).getByLabel(/^Note/).fill("Short delivery confirmed.")
  await sheet(page).getByLabel("Reject").check()
  await sheet(page).getByRole("button", { name: "Decide: Reject" }).click()
  await expect(sheet(page).locator('[data-option="reject"]').getByRole("status")).toContainText("the decider law is not satisfied")
  expect(cell.calls.map((c) => JSON.parse(c.body).choice)).toEqual(["approve", "reject"])
})

test("validate: a disclosed evaluated law refusal renders Fails with checked operands and Decided at", async ({ page }) => {
  await inbox(page)
  await page.route("**/api/host/v1/decisions/*:decide**", (route) => route.fulfill({
    status: 422,
    json: {
      format: "norn/refusal@2",
      code: "core.laws.violated",
      category: "precondition",
      retryable: false,
      message: "Refunds over 1,000.00 USD need a finance manager's approval.",
      explanation: "Refunds over 1,000.00 USD need a finance manager's approval.",
      decidedAt: "2027-01-15T08:00:00Z",
      reason: {
        law: "canon.refund.approval_authority",
        pin: { kind: "law", artifactId: "canon.refund.approval_authority.law", lawId: "approval_authority", version: "sha256:abc123" },
        subject: "canon.Refund/ref-1042",
        values: { amount: "1240.00 USD", role_limit: "1000.00 USD" },
      },
      diagnostics: [{ code: "core.laws.violated", message: "Refunds over 1,000.00 USD need a finance manager's approval.", span: null }],
    },
  }))
  await open(page, "Refund 1,240.00 USD")
  await sheet(page).getByLabel("Approve").check()
  await sheet(page).getByLabel(/^Note/).fill("Urgent customer request")
  await sheet(page).getByRole("button", { name: "Decide: Approve" }).click()
  await sheet(page).getByRole("button", { name: "Yes, approve" }).click()

  const panel = sheet(page).locator('[data-option="approve"] [data-refusal="disclosed"]')
  await expect(panel).toBeVisible()
  await expect(panel.getByRole("region", { name: "The request" })).toContainText("Approve")
  await expect(panel.getByRole("region", { name: "The request" })).toContainText("Urgent customer request")
  const check = panel.getByRole("region", { name: "The check" })
  await expect(check.locator('[data-verdict="fails"]')).toHaveText("Fails")
  await expect(check.locator('[data-checked="amount"]')).toContainText("1240.00 USD")
  await expect(check.locator('[data-checked="role_limit"]')).toContainText("1000.00 USD")
  const result = panel.getByRole("region", { name: "The result" })
  await expect(result).toContainText("Decided at")
  await expect(result.locator('time[datetime="2027-01-15T08:00:00Z"]')).toBeVisible()
  await expect(result).toContainText("Nothing was decided.")
  await shoot(page, "refused-disclosed")
})

test("validate: an unevaluated decision law refusal renders Not evaluated without listing choice as a checked value", async ({ page }) => {
  await inbox(page)
  await page.route("**/api/host/v1/decisions/*:decide**", (route) => route.fulfill({
    status: 403,
    json: {
      format: "norn/refusal@2",
      code: "decision.law_not_satisfied",
      category: "permission",
      retryable: false,
      message: "the decider law is not satisfied",
      explanation: "this decision names a law the cell cannot evaluate for the caller",
      decidedAt: "2027-01-15T08:00:00Z",
      reason: {
        law: "canon.refund.approval_authority",
        pin: { kind: "law", artifactId: "canon.refund.approval_authority.law", lawId: "approval_authority", version: "sha256:abc123" },
        subject: "decision/dec_refund",
        values: {},
      },
    },
  }))
  await open(page, "Refund 1,240.00 USD")
  await sheet(page).getByLabel("Approve").check()
  await sheet(page).getByRole("button", { name: "Decide: Approve" }).click()
  await sheet(page).getByRole("button", { name: "Yes, approve" }).click()

  const panel = sheet(page).locator('[data-option="approve"] [data-refusal="disclosed"]')
  await expect(panel).toBeVisible()
  await expect(panel).toContainText("This choice could not be checked against a rule, so nothing was decided.")
  await expect(panel.getByRole("region", { name: "The request" })).toContainText("Approve")
  const check = panel.getByRole("region", { name: "The check" })
  await expect(check.locator('[data-verdict="not-evaluated"]')).toHaveText("Not evaluated")
  await expect(check.locator('[data-verdict="fails"]')).toHaveCount(0)
  await expect(check.locator("[data-checked]")).toHaveCount(0)
  const result = panel.getByRole("region", { name: "The result" })
  await expect(result).toContainText("Decided at")
  await expect(result.locator('time[datetime="2027-01-15T08:00:00Z"]')).toBeVisible()
  await shoot(page, "refused-not-evaluated")
})

test("validate: a note the cell refuses lands on the note field", async ({ page }) => {
  await inbox(page)
  await open(page, "Recount it?")
  await sheet(page).getByLabel("Accept the count").check()
  await sheet(page).getByLabel(/^Note/).fill("y".repeat(501))
  await sheet(page).getByRole("button", { name: "Decide: Accept the count" }).click()
  const note = sheet(page).getByLabel(/^Note/)
  await expect(note).toHaveAttribute("aria-invalid", "true")
  await expect(note).toHaveAccessibleDescription("the note is longer than 500 characters")
})

test("expiry: past the deadline the cell refuses, and the sheet says it expired", async ({ page }) => {
  const cell = await inbox(page)
  await open(page, "Release the held shipment")
  cell.advance(46 * 60_000)
  await sheet(page).getByLabel("Keep holding").check()
  await sheet(page).getByRole("button", { name: "Decide: Keep holding" }).click()
  await sheet(page).getByRole("button", { name: "Yes, keep holding" }).click() // high risk: every choice confirms
  await expect(sheet(page).getByRole("status")).toHaveText("Expired")
  await shoot(page, "expired")
  await sheet(page).getByRole("button", { name: "Back to inbox" }).click()
  await expect(list(page)).toHaveCount(2)
})

test("reopen: leaving with a choice asks first; an outage retries with the same key and decides once", async ({ page }) => {
  const cell = await inbox(page)
  await open(page, "Recount it?")
  await sheet(page).getByLabel("Recount").check()
  await page.keyboard.press("Escape")
  await expect(sheet(page).getByRole("alertdialog", { name: "Leave without deciding?" })).toBeVisible()
  await page.getByRole("button", { name: "Keep deciding" }).click()
  await expect(sheet(page).getByLabel("Recount")).toBeChecked()
  cell.failNext()
  await sheet(page).getByRole("button", { name: "Decide: Recount" }).click()
  await expect(sheet(page).getByRole("button", { name: "Retry" })).toBeVisible()
  await shoot(page, "outage")
  await sheet(page).getByRole("button", { name: "Retry" }).click()
  await expect(sheet(page).getByRole("status")).toHaveText("Decided: Recount · by you")
  const keys = cell.calls.map((c) => JSON.parse(c.body).idempotencyKey)
  expect(new Set(keys).size).toBe(1)
})

test("decision transport refuses invalid keys and scopes replay to the decision", async ({ page }) => {
  await inbox(page)
  const decide = (id: string, choice: string, idempotencyKey: string) => page.evaluate(async ({ id, ...answer }) => {
    const reply = await fetch(`/api/host/v1/decisions/${id}:decide?orgId=org_demo&environmentId=analytics`, {
      method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(answer),
    })
    return { status: reply.status, json: await reply.json() }
  }, { id, choice, idempotencyKey })
  const count = "dec_UmVjb3VudC1iaW4"
  const shipment = "dec_UmVsZWFzZS1nb2xk"
  for (const key of [" ", "é".repeat(65)]) {
    expect(await decide(count, "recount", key)).toMatchObject({
      status: 422,
      json: { code: "request.invalid", diagnostics: [{ span: { pointer: "/idempotencyKey" } }] },
    })
  }
  expect(await decide(count, "recount", "shared")).toMatchObject({ status: 200, json: { outcome: "decided" } })
  expect(await decide(shipment, "hold", "shared")).toMatchObject({ status: 200, json: { outcome: "decided" } })
  expect(await decide(count, "recount", "shared")).toMatchObject({ status: 200, json: { outcome: "replayed" } })
  expect(await decide(count, "accept", "shared")).toMatchObject({ status: 409, json: { code: "decision.idempotency_conflict" } })
})

test("run view: a waiting run links to its decision; Run again starts a new run and reads it until it ends; an unknown run says so", async ({ page }) => {
  await session(page)
  const cell = await decisionCell(page)
  await page.goto("/runs/run_restock_7")
  await expect(page.getByRole("heading", { name: "Restock gold" })).toBeVisible()
  await expect(page.getByText("Waiting on a decision")).toBeVisible()
  await expect(page.getByRole("list", { name: "Steps" }).getByRole("listitem").nth(1)).toContainText("Waiting on a person")
  await shoot(page, "run-waiting")
  await page.getByRole("link", { name: "Open decision" }).click()
  await expect(sheet(page).getByRole("heading", { name: /Release the held shipment/ })).toBeVisible()
  await page.goto("/runs/run_restock_7")
  await page.getByRole("button", { name: "Run again" }).click()
  await expect(page).toHaveURL(/\/runs\/run_[0-9a-f-]{36}$/)
  const fetchOrders = page.getByRole("listitem").filter({ hasText: "Fetch orders" })
  await expect(fetchOrders).toContainText("Waiting on an executor")
  await finishWatchedRun(page, cell)
  await expect(page.getByText("Succeeded")).toBeVisible({ timeout: 20_000 })
  await page.goto("/runs/run_nope")
  await expect(page.getByText("no such run", { exact: true })).toBeVisible()
})

test("run view, first cut: without steps the run shows its state, flow and generation, says step details are coming, and is read again when the cell says it changed", async ({ page }) => {
  await session(page)
  const cell = await decisionCell(page, { legacy: true })
  let reads = 0
  page.on("request", (request) => { if (request.url().includes("/api/host/v1/runs/run_restock_7")) reads += 1 })
  await page.goto("/runs/run_restock_7")
  await expect(page.getByRole("heading", { name: "Restock gold" })).toBeVisible()
  const card = page.getByRole("region", { name: "Run" })
  await expect(card).toContainText("awaiting_perform_ask_manager")
  await expect(card).toContainText("Generation")
  await expect(card).toContainText("Step details are coming soon")
  await expect(page.getByRole("list", { name: "Steps" })).toHaveCount(0)
  await expect(page.getByText("In progress")).toBeVisible()
  await shoot(page, "run-first-cut")
  // Nothing polls (UI-LIVE-1): a commit that changes the run is announced on the live socket and read once.
  await page.waitForTimeout(3_000)
  expect(reads).toBe(1)
  await finishWatchedRun(page, cell)
  await expect.poll(() => reads, { timeout: 15_000 }).toBeGreaterThan(1)
})

test("run view, first cut: a run the cell calls terminal reads as ended and is not read again", async ({ page }) => {
  await session(page)
  await decisionCell(page, { legacy: true })
  let reads = 0
  page.on("request", (request) => { if (request.url().includes("/api/host/v1/runs/run_count_3")) reads += 1 })
  await page.goto("/runs/run_count_3")
  await expect(page.getByText("Ended", { exact: true })).toBeVisible()
  await expect(page.getByText("Live", { exact: true })).toHaveCount(0)
  await page.waitForTimeout(7_000) // an ended run is not watched: no socket subscription, no read
  expect(reads).toBe(1)
})

test("not served and no cell: the inbox and the run view say why, and call nothing", async ({ page }) => {
  await session(page)
  await page.route("**/api/host/v1/decisions**", (route) => route.fulfill({ status: 404, body: "" }))
  await page.route("**/api/host/v1/runs**", (route) => route.fulfill({ status: 404, body: "" }))
  await page.goto("/decisions")
  await expect(page.getByText("This cell doesn't serve decisions yet.")).toBeVisible()
  await page.goto("/runs/run_restock_7")
  await expect(page.getByText("This cell doesn't serve runs yet.")).toBeVisible()
  await shoot(page, "unavailable")
  await page.unrouteAll({ behavior: "ignoreErrors" })
  await session(page, null)
  let calls = 0
  await page.route("**/api/host/**", (route) => { calls += 1; return route.fulfill({ status: 500 }) })
  await page.goto("/decisions")
  await expect(page.getByText("This workspace has no data cell yet.")).toBeVisible()
  expect(calls).toBe(0)
})

// UI polish: on a phone each question wraps in full (no ellipsis), the deadline moves to the meta line, and
// the meta line's items are spaced by the gap alone, so no wrapped line starts or ends on a stray "·".
test("view at 390px: every question wraps in full, the deadline sits in the meta line, and no separator dangles", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await inbox(page)
  await expect(list(page)).toHaveCount(3)
  for (const row of await list(page).all()) {
    const question = row.locator("[data-question]")
    // Not clipped: the clamp (three lines here) holds the whole question.
    expect(await question.evaluate((element) => element.scrollHeight <= element.clientHeight + 1), await question.innerText()).toBe(true)
    const meta = row.locator("[data-meta]")
    await expect(meta.getByText(/left$/)).toBeVisible()
    // No item of the meta line is a bare separator.
    expect(await meta.evaluate((element) => [...element.children].map((child) => (child.textContent ?? "").trim()).filter((text) => text === "·" || text === ""))).toEqual([])
  }
  await expect(list(page).nth(1)).toContainText("Refund 1,240.00 USD to Al Noor Trading for the short delivery?")
  await shoot(page, "inbox-390")
})
