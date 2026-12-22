import { ownedProcess, ownedScratch } from "../../../tools/norn-ts/src/owned-process.ts"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { copyFileSync, mkdirSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { chromium } from "playwright-core"
import { admitInteraction, measureControl } from "./control-admission.ts"
import { checkBrowserTools } from "./check-web-tools.ts"
import { previewOrigin } from "./preview-origin.ts"

const sweep = process.argv[2] === "--sweep"
if (sweep && process.argv[3] === "--help") {
  console.log(`Run from apps/studio with Chromium and FFmpeg installed by playwright-core.
Studio requires EXACT_CHECKOUT, EXACT_PREVIEW_HOME and norn on PATH.
Run EXACT_SWEEP_BINDINGS=1 bun run pack:preview and bash scripts/exact-studio.sh sweep-work, then bun scripts/check-exact-ui.ts --sweep.
For a different app run bun scripts/check-exact-ui.ts --sweep ./config.ts on its browser host.
Default-export a SweepConfig from scripts/sweep.ts with url, boot (argv), contracts (directory),
routes(browser) returning role, route, state, prepare(page) returning a click target, and ready(page).
Use enter(page) for role setup, configure(page,locale,theme) for app preferences and journeys for videos.
Set PROOF_DIR to an empty output directory and SWEEP_BASE to the branch or commit to compare.
The sweep runs three times. setup(pass) may seed an isolated host and return its async cleanup function.
Set SWEEP_ONLY to screen names separated by semicolons for a partial run. It reports the rest as missing and never passes.
Use bun scripts/sweep-markdown.ts RUN_ID to print the pull request summary.
Set budget, noise and findingsBudget to paths relative to the project root.
Generate noise with bun scripts/sweep-noise.ts SHA RUN FIRST_TIMINGS SECOND_TIMINGS from two runs of the same commit. Use chromeBudget and localeBudget for separate chrome and translation baselines.
Mark bound text with data-sweep-text="data" or data-user-data and identifiers with data-identifier.
Use --sweep --write to lower the findings budget after a complete capture. New or increased keys fail. Compare observed.json before accepting an initial baseline.`)
  process.exit(0)
}
const configPath = process.argv.slice(3).find(value => value !== "--write")
if (sweep && configPath) {
  const { runConfig } = await import("./sweep.ts")
  await runConfig(configPath)
  process.exit(process.exitCode ?? 0)
}
const pack = sweep ? process.env.EXACT_PREVIEW_HOME : process.env.EXACT_LIVE_TEST
if (sweep && !pack) throw Error("Set EXACT_PREVIEW_HOME and run bun run pack:preview first, or pass --sweep ./config.ts")
const dist = sweep ? join(pack!,readFileSync(join(pack!,"current"),"utf8").trim(),"dist") : process.argv[2]!
const temp = ownedScratch(join(process.cwd(), ".screen-test-"))
const db = join(temp, "preview.db")
const file = join(temp, "collections.screen.ts")
const code = readFileSync(join(import.meta.dir, "../exact/collections.screen.ts"), "utf8")
const cli = [process.execPath, join(import.meta.dir, "exact-ui.ts")]
function run(args: string[], reject?: RegExp) {
  const p = Bun.spawnSync([...cli, ...args])
  if (reject) {
    assert.notEqual(p.exitCode, 0)
    assert.match(p.stderr.toString(), reject)
    return
  }
  assert.equal(p.exitCode, 0, p.stderr.toString())
  if (args[0] === "seed-orders") console.error(p.stderr.toString().trim())
  return JSON.parse(p.stdout.toString())
}
function digest() {
  const h = createHash("sha256")
  for (const name of readdirSync(dist, { recursive: true, encoding: "utf8" }).sort().filter(n => !n.startsWith(".") && /\.(js|css|html|plan|wasm|png|woff2)$/.test(n)))
    h.update(name).update(readFileSync(join(dist, name)))
  return h.digest("hex")
}
async function recordSamples(browser: import("playwright-core").Browser, root: string, generation: string) {
  const cases = [[50, true], [200, false], [200, true], [1000, false], [1000, true]] as const
  const versions = { build: generation, assetsSha256: before, browser: browser.version(), engine: "chromium" }
  const link = { offline: false, latency: 150, downloadThroughput: 256_000, uploadThroughput: 64_000 }
  const rounds = Number(process.env.RECORD_BENCH)
  assert(Number.isSafeInteger(rounds) && rounds >= 1 && rounds <= 25)
  for (let round = 0; round < rounds; round++) {
    for (let i = 0; i < cases.length; i++) {
      const [limit, eager] = cases[(round + i) % cases.length]!
      const page = await browser.newPage({ viewport: { width: 1500, height: 910 }, locale: "en-US" })
      const cdp = await page.context().newCDPSession(page)
      const trials = limit === 200 && !eager ? ["cold", "repeat", "constrained"] : ["cold"]
      try {
        await cdp.send("Network.enable")
        for (const trial of trials) {
          const constrained = trial === "constrained"
          await cdp.send("Network.setCacheDisabled", { cacheDisabled: trial !== "repeat" })
          if (constrained) await cdp.send("Network.emulateNetworkConditions", link)
          const target = root + "studio?bench=1000000&rows=" + limit + (eager ? "&mount=all" : "")
          const meta = { ...versions, round, limit, eager, trial, logicalRows: 1000000, transport: "synthetic-loopback-sse",
            cache: trial === "repeat" ? "repeat-no-store" : "bypass", network: constrained ? link : null }
          let requests = 0
          const count = () => { requests++ }
          page.on("request", count)
          try {
            await page.goto(target, { waitUntil: "domcontentloaded", timeout: 90000 })
            const output = page.locator("output").filter({ hasText: "BENCH {" })
            const data = JSON.parse((await output.innerText({ timeout: 90000 })).slice(6))
            assert.equal(data.build, generation)
            assert.equal(data.error, undefined, data.error)
            assert.equal(data.limit, limit)
            assert.equal(data.eager, eager)
            assert.equal(data.size, meta.logicalRows)
            assert(eager ? data.rows === limit : data.rows > 0 && data.rows < limit)
            const listRequests = requests
            const pager = page.getByTestId("record-pager")
            assert.equal(await pager.getByRole("button", { name: "Previous page" }).count(), 1)
            assert.equal(await pager.getByRole("button", { name: "Next page" }).count(), 1)
            assert.equal(await pager.getByRole("button").allTextContents().then(labels => labels.join("").trim()), "")
            const footer = await pager.boundingBox()
            const search = await page.getByLabel("Search records", { exact: true }).boundingBox()
            assert(footer && search && footer.y > search.y + search.height && footer.height <= 48)
            const heap: number[] = []
            const keys: number[] = []
            if (trial === "repeat") {
              for (let pass = 0; pass <= 6; pass++) {
                if (pass) {
                  await page.getByTestId("pin-studio-lake").click()
                  await page.getByTestId("pin-studio-ontology").click()
                  await page.getByTestId("object-type-Order").click()
                  await page.getByTestId("object-view-Records").click()
                  await page.getByTestId("record-ORD-1").waitFor()
                  const input = page.getByLabel("Search records", { exact: true })
                  await input.focus()
                  const start = await page.evaluate(() => performance.now())
                  await page.keyboard.press("x")
                  await page.getByTestId("record-ORD-4").waitFor()
                  await page.getByTestId("record-ORD-1").waitFor({ state: "detached" })
                  keys.push(await page.evaluate(() => new Promise<number>(resolve =>
                    requestAnimationFrame(() => setTimeout(() => resolve(performance.now()), 0)))) - start)
                  await input.fill("")
                  await page.getByTestId("record-ORD-1").waitFor()
                  await page.getByTestId("record-ORD-1").evaluate(element => {
                    let port = element.parentElement!
                    while (port.scrollHeight <= port.clientHeight + 2) port = port.parentElement!
                    port.scrollTop = port.scrollHeight
                  })
                  await page.getByTestId("record-ORD-" + limit).waitFor()
                }
                await cdp.send("HeapProfiler.collectGarbage")
                heap.push((await cdp.send("Runtime.getHeapUsage")).usedSize)
              }
            }
            let recovery: null | { outcome: string; elapsedMs: number } = null
            if (constrained) {
              await page.getByTestId("pin-studio-lake").click()
              await cdp.send("Network.emulateNetworkConditions", { ...link, offline: true })
              await page.getByTestId("pin-studio-ontology").click()
              await page.getByTestId("object-type-Order").click()
              await page.getByTestId("object-view-Records").click()
              await page.getByRole("button", { name: "Try again", exact: true }).first().waitFor({ timeout: 10000 })
              await cdp.send("Network.emulateNetworkConditions", link)
              const start = performance.now()
              await page.getByRole("button", { name: "Try again", exact: true }).first().click()
              await page.getByTestId("record-ORD-1").waitFor()
              recovery = { outcome: "explicit-retry", elapsedMs: Math.round(performance.now() - start) }
            }
            console.log(JSON.stringify({ kind: "record-explorer", ...meta, data, listRequests,
              postGcHeapBytes: heap, driverKeyToFrameMs: keys, recovery }))
          } catch (error) {
            console.log(JSON.stringify({ kind: "record-explorer", ...meta, error: String(error) }))
            throw error
          } finally { page.off("request", count) }
        }
      } finally { await page.close() }
    }
  }
}

const before = digest()
const themePath = join(temp, "app.forma")
const original = readFileSync(join(import.meta.dir, "../exact/app.forma"), "utf8")
const url = previewOrigin() + "/"

async function startPreview(home:string) {
  const database = join(home,"preview.db")
  const launch = pack ? ["live",pack,database,home] : ["serve",dist,database]
  const scope = join(home,"cell","purchasing-v2")
  mkdirSync(scope,{recursive:true})
  writeFileSync(join(home,"app.forma"),original)
  copyFileSync(join(import.meta.dir,"../exact/purchasing.norn.ts"),join(scope,"purchasing.ts"))
  assert.equal(run(["seed-orders",scope]),6)
  writeFileSync(join(scope,"ready"),"")
  const proc = ownedProcess([...cli,...launch],{env:{...process.env,EXACT_PROOF_CELL_HOME:home},errors:"inherit"})
  const stop = async () => {
    proc.kill()
    await proc.exited
  }
  try {
    const ready = await proc.stdout.getReader().read()
    assert.equal(new TextDecoder().decode(ready.value).trim(),url)
    return stop
  } catch (error) {
    await stop()
    throw error
  }
}

try {
  if (sweep) {
    const { runSweep } = await import("./sweep.ts")
    const { studio } = await import("./sweep-studio.ts")
    const { startDemo } = await import("./sweep-work.ts")
    await runSweep({...studio(url),async setup(pass) {
      const home = join(temp,String(pass))
      const stop = await startPreview(home)
      try {
        const work = await startDemo(join(home,"sample"))
        return async () => {
          try { await work.close() }
          finally { await stop() }
        }
      } catch (error) {
        await stop()
        throw error
      }
    }})
  } else {
    const stop = await startPreview(temp)
    try {
      if (process.argv[3] === "--contract") {
        const test = Bun.spawn([process.execPath, "exact.mjs", "test", "web", "--url", url], {
          stdout: "inherit", stderr: "inherit",
        })
        assert.equal(await test.exited, 0)
      } else await checkPreview(url)
    } finally { await stop() }
  }
} finally {
  rmSync(temp, { recursive: true, force: true })
}

async function checkPreview(url: string) {
  const ordersEndpoint = url + "__norn/purchasing"
  assert.equal((await fetch(ordersEndpoint, { headers: { Origin: "https://example.org" } })).status, 403)
  const review = (body: object) => fetch(ordersEndpoint, { method: "POST",
    headers: { "content-type": "application/json", Origin: new URL(url).origin }, body: JSON.stringify(body) })
  assert.equal((await review({ id: "ORD-1045", version: 1, flagged: true, role: "buyer" })).status, 400)
  assert.equal((await review({ id: "ORD-1045", version: 0, flagged: true })).status, 409)
  const endpoint = url + "__norn/screens"
  assert.equal((await fetch(endpoint, { method: "POST" })).status, 403)
  assert.equal((await fetch(endpoint, { headers: { Origin: "https://example.org" } })).status, 403)
  assert.equal((await fetch(url + ".gen/modules.json")).status, 404)
  for (const route of ["studio", "operations/Orders", "studio/Mappings", "studio/Ontology", "studio/Objects", "studio/Knowledge%20graph", "orders/ORD-1045", "dashboards/receivables"]) {
    assert.match((await fetch(url + route)).headers.get("content-type") ?? "", /^text\/html/)
  }
  assert.equal((await fetch(url + "unknown")).status, 404)
  const executablePath = process.env.CHROME
  const browser = await chromium.launch(executablePath ? { executablePath } : {})
  try {
    if (process.env.RECORD_BENCH) {
      assert(pack, "Set EXACT_LIVE_TEST to the isolated preview pack")
      const generation = readFileSync(join(pack, "current"), "utf8").trim()
      assert.equal(join(pack, generation, "dist"), dist, "Measure the same distribution that the preview serves")
      await recordSamples(browser, url, generation)
    }
    const page = await browser.newPage({ viewport: { width: 1440, height: 1000 } })
    const errors: string[] = []
    let documents = 0
    page.on("pageerror", e => errors.push(e.message))
    page.on("response", r => {
      if (!r.ok() && r.request().resourceType() === "image") errors.push("Image unavailable " + r.url())
    })
    page.on("request", r => { if (r.resourceType() === "document") documents++ })
    page.setDefaultTimeout(7500)
    const text = (s: string) => page.getByText(s, { exact: true }).filter({ visible: true }).first()
    const capture = async (name: string) => {
      if (process.env.PROOF_DIR) await page.screenshot({path: join(process.env.PROOF_DIR, name + ".png")})
    }
    let release!: () => void
    const gate = new Promise<void>(resolve => { release = resolve })
    await page.route(endpoint + "?stream=1", async route => {
      await gate
      await route.continue()
    }, { times: 1 })
    await page.goto(url)
    await text("$172,100").waitFor()
    await page.waitForFunction(() => Array.from(document.images).some(img =>
      img.src.includes("norn") && img.complete && img.naturalWidth > 0))
    await page.evaluate(async () => { await document.fonts.ready })
    const theme = await page.getByTestId("work-title").evaluate(el => ({
      family: getComputedStyle(el).fontFamily,
      size: getComputedStyle(el).fontSize,
      faces: Array.from(document.fonts).filter(face => face.status === "loaded").map(face => face.family),
    }))
    const titleFace = theme.family.split(",")[0]!.replaceAll('"', "")
    assert.ok(theme.faces.includes(titleFace), JSON.stringify(theme))
    assert.equal(theme.size, "17px", JSON.stringify(theme))
    const font = await page.evaluate(family => Array.from(document.styleSheets)
      .flatMap(sheet => Array.from(sheet.cssRules))
      .find(rule => rule instanceof CSSFontFaceRule &&
        rule.style.fontFamily.replaceAll('"', "") === family)?.cssText, titleFace)
    assert.match(font ?? "", /manrope(?:-[a-zA-Z0-9_]+)?\.woff2/i)
    const metric = await page.getByTestId("total").evaluate(el => ({
      font: getComputedStyle(el).fontFamily, size: getComputedStyle(el).fontSize,
      shadow: getComputedStyle(el.parentElement!).boxShadow, border: getComputedStyle(el.parentElement!).borderTop,
    }))
    assert.equal(metric.font, theme.family)
    assert.equal(metric.size, "22px")
    assert.equal(metric.shadow, "none")
    assert.equal(metric.border, "1px solid rgb(225, 228, 233)")
    const reviewStyle = await page.getByTestId("review").evaluate(el => {
      const style = getComputedStyle(el)
      return [style.boxShadow, style.backgroundColor, style.color]
    })
    assert.deepEqual(reviewStyle, ["none", "rgb(24, 24, 24)", "rgb(255, 255, 255)"])
    const currentPin = async (id: string, count: number) => {
      const pins = page.locator('[data-testid^="pin-"]').filter({ visible: true })
      assert.equal(await pins.count(), count)
      assert.deepEqual(await pins.evaluateAll(nodes => nodes.filter(el => el.getAttribute("aria-current") === "true")
        .map(el => el.getAttribute("data-testid"))), ["pin-" + id])
    }
    await currentPin("operations-purchasing", 3)
    await capture("operations")
    await page.getByTestId("page-operations-Orders").click()
    await page.getByTestId("work-title").filter({hasText:"Orders"}).waitFor()
    assert.ok(new URL(page.url()).pathname.endsWith("/operations/Orders"), page.url())
    await page.getByTestId("page-operations-Flagged").click()
    assert.ok(new URL(page.url()).pathname.endsWith("/operations/Flagged"), page.url())
    await page.goBack()
    await page.getByTestId("work-title").filter({hasText:"Orders"}).waitFor()
    assert.ok(new URL(page.url()).pathname.endsWith("/operations/Orders"), page.url())
    await page.goForward()
    await page.getByTestId("work-title").filter({hasText:"Flagged"}).waitFor()
    for (let i=0;i<26;i++) {
      const title = i%2 ? "Flagged" : "Orders"
      await page.getByTestId("page-operations-" + title).click()
      await page.getByTestId("work-title").filter({hasText:title}).waitFor()
    }
    assert.equal(await page.getByTestId("order-inbox").count(),1)
    await page.getByTestId("page-operations-Overview").click()
    await page.getByTestId("work-title").filter({hasText:"Overview"}).waitFor()
    const direct = await page.context().newPage()
    try {
      await direct.goto(url + "studio/Mappings")
      const mappings = direct.getByTestId("data-title").filter({hasText:"Mappings"})
      await mappings.waitFor()
      assert.equal(new URL(direct.url()).pathname, "/studio/Mappings")
      await direct.reload()
      await mappings.waitFor()
    } finally { await direct.close() }
    if (pack) {
      const reviewColor = async (target: string) => {
        await page.waitForFunction(color => {
          const element = document.querySelector('[data-testid="review"]')
          return element && getComputedStyle(element).backgroundColor === color
        }, target)
      }
      const edited = original.replace("action.fill = light-dark(#181818", "action.fill = light-dark(#5046e5")
      assert.notEqual(edited, original)
      await reviewColor("rgb(24, 24, 24)")
      const start = performance.now()
      writeFileSync(themePath + ".tmp", edited)
      renameSync(themePath + ".tmp", themePath)
      await reviewColor("rgb(80, 70, 229)")
      console.log(JSON.stringify({themeVisibleMs: Math.round(performance.now() - start)}))
      await capture("live-theme")
      const warning = page.waitForEvent("console", m => m.text().includes("Theme update refused"))
      writeFileSync(themePath, "invalid theme")
      await warning
      await reviewColor("rgb(80, 70, 229)")
      writeFileSync(themePath, original)
      await reviewColor("rgb(24, 24, 24)")
      assert.equal(documents, 1)
    }
    const button = (name: string) => page.getByRole("button", { name, exact: true }).first()
    await button("Open Collections").click()
    await page.getByTestId("page-operations-Outstanding").waitFor()
    assert.equal(await page.getByTestId("link-operations-ORD-1045").count(), 0)
    await button("Paid").click()
    await text("Atlas Mills").waitFor()
    assert.equal(await button("Orders").count(), 0)
    await currentPin("operations-collections", 3)
    await capture("collections")
    await button("Open Purchasing").click()
    assert.equal(await page.getByTestId("page-operations-Paid").count(), 0)
    await button("Collapse sidebar").click()
    await button("Expand sidebar").click()
    const recent = page.getByTestId("recent-operations-Paid")
    await recent.waitFor()
    const rail = page.getByTestId("space-list-operations")
    const row = await rail.getByRole("button").evaluateAll(buttons => buttons.map(button => ({
      top: button.getBoundingClientRect().top, label: button.getAttribute("aria-label"),
      current: button.getAttribute("aria-current") === "true", text: button.textContent?.trim(),
    })))
    assert.deepEqual(row.map(item => item.label), ["Work", "Studio", "All spaces"])
    assert.equal(new Set(row.map(item => item.top)).size, 1)
    assert.equal(row.every(item => !item.text), true)
    assert.deepEqual(row.filter(item => item.current).map(item => item.label), ["Work"])
    await button("All spaces").click()
    const filterSpaces = page.getByPlaceholder("Find a space").filter({ visible: true })
    const searchShell = page.getByTestId("search-shell-operations")
    const field = await filterSpaces.boundingBox()
    assert.ok(field)
    assert.deepEqual(field, await searchShell.boundingBox())
    await filterSpaces.fill("stu")
    await button("Clear search").click()
    assert.equal(await filterSpaces.inputValue(), "")
    assert.equal(await filterSpaces.evaluate(el => el === document.activeElement), true)
    await filterSpaces.fill("stu")
    await page.getByTestId("space-operations-studio").waitFor()
    assert.equal(await page.getByTestId("space-operations-operations").count(), 0)
    await button("Back to views").click()
    await recent.waitFor()
    await button("Clear recent views").click()
    assert.equal(await recent.count(), 0)
    await currentPin("operations-purchasing", 3)
    await button("Settings").click()
    await page.getByRole("dialog", { name: "Settings" }).waitFor()
    await page.getByTestId("theme-dark").click()
    assert.equal(await page.getByTestId("theme-dark").getAttribute("aria-checked"), "true")
    await page.getByTestId("language-ar").click()
    await page.getByRole("dialog", { name: "الإعدادات" }).waitFor()
    await page.getByTestId("language-en").click()
    await page.getByTestId("theme-light").click()
    await button("Close settings").click()
    const find = page.getByRole("textbox", { name: "Search workspace", exact:true }).filter({ visible: true })
    await find.fill("stu")
    await page.getByTestId("space-operations-studio").waitFor()
    assert.equal(await page.getByTestId("space-operations-operations").count(), 0)
    await find.fill("")
    await page.keyboard.press("Control+k")
    assert.equal(await find.evaluate(el => el === document.activeElement), true)
    await find.fill("flag")
    await button("Flagged").click()
    await text("No matching orders").waitFor()
    await button("Overview").click()
    const orders = page.getByPlaceholder("Order or customer").filter({ visible: true })
    await orders.fill("atlas")
    await text("Atlas Mills").waitFor()
    assert.equal(await page.getByTestId("order-ORD-1045").count(), 0)
    await orders.fill("")
    const palette = (tab: typeof page) => tab.getByTestId("work-title").evaluate(el => getComputedStyle(el).colorScheme)
    assert.equal(await palette(page),"light")
    await button("Toggle theme").click()
    assert.equal(await palette(page),"dark")
    await capture("dark")
    const restored = await page.context().newPage()
    try {
      await restored.goto(url)
      assert.equal(await palette(restored),"dark")
      await restored.reload()
      assert.equal(await palette(restored),"dark")
    } finally { await restored.close() }
    await button("Toggle theme").click()
    assert.equal(await palette(page),"light")
    const sidebar = page.getByTestId("rail-operations")
    assert.equal(await sidebar.getByText("Northwind Trading").count(), 0)
    await button("Orders").click()
    await page.getByTestId("order-filter-Open").click()
    assert.equal(await page.getByTestId("order-count").innerText(), "3")
    assert.equal(await page.getByTestId("order-ORD-1044").count(), 0)
    await page.getByTestId("order-ORD-1045").click()
    await page.getByTestId("lineage").click()
    await text("Deposit history").waitFor()
    await capture("deposit")
    await page.getByTestId("order-ORD-1043").click()
    await page.getByTestId("order-detail-ORD-1043").waitFor()
    assert.equal(await page.getByTestId("history").count(), 0)
    await page.getByTestId("detail-received").waitFor()
    assert.equal(await page.getByTestId("detail-received").innerText(), "$12,000")
    await page.getByTestId("flag").click()
    await button("Undo flag").waitFor()
    const other = await page.context().newPage()
    try {
      await other.goto(url)
      await other.getByTestId("page-operations-Flagged").click()
      await other.getByTestId("order-ORD-1043").waitFor()
      await other.reload()
      await other.getByTestId("page-operations-Flagged").click()
      await other.getByTestId("order-ORD-1043").waitFor()
    } finally { await other.close() }
    await orders.fill("north")
    await page.getByTestId("order-detail-ORD-1045").waitFor()
    await button("Flagged").click()
    await page.getByTestId("order-detail-ORD-1043").waitFor()
    assert.equal(await orders.inputValue(), "")
    await page.getByTestId("flag").click()
    await page.getByTestId("empty-orders").waitFor()
    assert.equal(await page.getByTestId("order-detail-ORD-1043").count(), 0)
    await button("Overview").click()
    await page.getByTestId("order-ORD-1045").click()
    await page.getByTestId("back-orders").click()
    await text("Orders by date").waitFor()
    await page.getByTestId("due").click()
    await page.getByTestId("metric-trace").waitFor()
    assert.equal(await page.locator('[data-testid^="contribution-"]').count(), 3)
    await page.getByTestId("contribution-ORD-1045").click()
    await page.getByTestId("detail-due").click()
    await text("Deposit history").waitFor()
    await page.getByTestId("back-orders").click()
    await button("Studio").click()
    await page.getByTestId("data-view-datasets").click()
    await page.getByTestId("dataset-explorer").waitFor()
    await currentPin("studio-lake", 5)
    for (const id of ["lake", "ontology", "mapper", "flows", "connections"]) {
      await page.getByTestId("pin-studio-" + id).waitFor()
    }
    await page.getByTestId("page-studio-Data lake").or(page.getByTestId("pin-studio-lake").and(page.locator('[aria-current="page"]'))).waitFor()
    await capture("studio")
    for (const [id, value] of [["Orders", "$172,100"], ["Time entries", "18.5 h"], ["Expenses", "$1,325"]]) {
      await page.getByTestId("dataset-" + id).click()
      assert.equal(await page.getByTestId("summary-" + id).innerText(), value)
    }
    await page.getByTestId("dataset-Orders").click()
    for (const id of ["order_id", "customer", "amount", "currency", "order_date", "paid"]) {
      await page.getByTestId("dataset-map-" + id).waitFor()
    }
    await page.getByTestId("dataset-map-paid").click()
    await currentPin("studio-mapper", 5)
    assert.equal(await page.getByTestId("selected-field").innerText(), "Order.paid")
    for (const [source, amount] of [["Email", "20,000.00"], ["PDF", "20,000.00"], ["ERP", "0.00"]]) {
      assert.equal(await page.getByTestId("source-" + source).innerText(), amount)
    }
    await capture("mappings")
    await page.getByTestId("record-lineage").click()
    assert.equal(await page.getByTestId("data-title").innerText(), "Lineage")
    assert.equal(await page.getByTestId("selected-field").innerText(), "Order.paid")
    await capture("lineage")
    await page.getByTestId("dataset-Time entries").click()
    await page.getByTestId("map-TimeEntry.duration").click()
    assert.equal(await page.getByTestId("selected-field").innerText(), "TimeEntry.duration")
    await page.getByTestId("lake").click()
    const findDataset = page.getByLabel("Find datasets", { exact: true })
    await findDataset.fill("Warehouse Lot Balance")
    await text("14 mapping rules").waitFor()
    await page.getByTestId("dataset-map-2").click()
    assert.equal(await page.getByTestId("selected-field").innerText(), "Quantity")
    await text("quantity → canon.Holding.quantity").waitFor()
    await capture("installed-schema-sample")
    await page.getByTestId("lake").click()
    await page.setViewportSize({ width: 390, height: 844 })
    await capture("datasets-phone")
    await page.getByTestId("dataset-Expenses").click()
    await button("Try changes").click()
    await page.getByLabel("E-441 team", { exact: true }).waitFor()
    await page.setViewportSize({ width: 1440, height: 1000 })
    await button("Open Ontology").click()
    await currentPin("studio-ontology", 5)
    assert.equal(await page.getByTestId("object-title").innerText(), "Holding")
    await page.getByTestId("relation-owner").waitFor()
    await page.getByTestId("relation-custodian").waitFor()
    const checkDiagram = async (count:number) => {
      const offsets = await page.getByTestId("type-diagram").evaluate(diagram => {
        const center = diagram.querySelector('[data-testid="type-center"]')!.getBoundingClientRect()
        const points:number[] = []
        for (const direction of ["in","out"]) {
          const nodes = [...diagram.querySelectorAll(`[data-testid^="neighbor-${direction}-"]`)]
          const layer = diagram.querySelector(direction === "in" ? '[data-testid="incoming-links"]' : '[data-testid="outgoing-links"]')!
          const paths = [...layer.querySelectorAll<SVGPathElement>("path")].filter(p => p.getAttribute("d")?.includes(" C"))
          paths.forEach((path,i) => {
            const node = nodes[i]!.getBoundingClientRect()
            const [source,target] = direction === "in" ? [node,center] : [center,node]
            for (const [bounds,length,x] of [[source,0,source.right],[target,path.getTotalLength(),target.left]] as const) {
              const point = path.getPointAtLength(length).matrixTransform(path.getScreenCTM()!)
              points.push(Math.hypot(point.x-x,Math.max(bounds.top-point.y,point.y-bounds.bottom,0)))
            }
          })
        }
        return points
      })
      assert.equal(offsets.length,count*2)
      assert.ok(Math.max(...offsets)<1,"Detached type diagram endpoint")
    }
    await checkDiagram(4)
    async function exercise(purpose: "panel" | "choice", requested: string) {
      const panel = purpose === "panel"
      const group = panel ? "object-view" : "graph-group"
      const prefix = panel ? "object-panel-" : "graph-layout-"
      const key = panel ? "object-subject-" : "graph-subject-"
      const content = page.locator(`[data-testid^="${prefix}"]:visible`)
      const subject = async () => (await page.locator(`[data-testid^="${key}"]:visible`).getAttribute("data-testid"))!.slice(key.length)
      const before = await content.innerText()
      const original = await subject()
      await page.getByTestId(group + "-" + requested).click()
      await page.getByTestId(prefix + requested).waitFor()
      if (requested === "Records") await page.getByTestId("record-count").waitFor()
      const track = page.getByTestId(group)
      if (panel) {
        const label = requested === "Lineage" ? "Mappings" : requested
        assert.equal(await track.getByRole("tab",{selected:true,name:label,exact:true}).count(),1)
        assert(await page.getByRole("tabpanel",{name:label,exact:true}).isVisible())
      }
      await track.scrollIntoViewIfNeeded()
      admitInteraction(join(import.meta.dir,"../exact"),{
        ...await track.evaluate(measureControl), purpose, requested,
        displayed:(await content.getAttribute("data-testid"))!.slice(prefix.length),
        subject:original, displayed_subject:await subject(), before, after:await content.innerText(),
      })
    }
    for (const width of [622,1440]) {
      await page.setViewportSize({width,height:1000})
      for (const tab of ["Fields","Records","Lineage","Relationships"]) {
        await exercise("panel",tab)
        if (tab === "Fields") assert.equal(await page.getByTestId("field-count").innerText(),"10 fields")
      }
      const links = page.getByTestId("object-panel-Relationships").locator(
        width < 1200 ? 'button[data-testid^="link-property-"]:visible' : 'button[data-testid^="neighbor-"]:visible')
      assert.equal(await links.count(),width < 1200 ? 5 : 4)
      for (const link of await links.all()) {
        await link.scrollIntoViewIfNeeded()
        assert(await link.evaluate(node => {
          const r = node.getBoundingClientRect()
          return node.contains(document.elementFromPoint(r.x + r.width / 2,r.y + r.height / 2))
        }),await link.getAttribute("aria-label") ?? "Unreachable relationship")
      }
      const relation = width < 1200 ? button("Holding → Owned by → Party") : page.getByTestId("neighbor-out-canon.Party")
      await relation.click()
      assert.equal(await page.getByTestId("object-title").innerText(),"Party")
      await exercise("panel","Records")
      assert.equal(await page.getByTestId("record-count").innerText(),"3")
      await page.getByTestId("open-directory").click()
      await page.getByTestId("object-type-canon.Holding").click()
      await page.getByTestId("object-subject-canon.Holding").waitFor()
      assert.equal(await page.getByTestId("record-count").innerText(),"2")
      await exercise("panel","Relationships")
    }
    assert.equal(await page.getByTestId("object-view-Lineage").innerText(),"Mappings")
    await page.getByTestId("source-dataset-Shopify-InventoryLevel").click()
    assert.match(await page.getByTestId("mapping-detail").innerText(),/Shopify/)
    await page.getByTestId("source-dataset-ERPNext-Warehouse Lot Balance").click()
    assert.match(await page.getByTestId("mapping-detail").innerText(),/ERPNext/)
    await page.getByTestId("mapping-clear").click()
    await page.getByTestId("object-view-Relationships").click()
    await page.getByTestId("type-center").click()
    const sources = page.locator('[data-testid^="mapping-path-"]')
    const targets = page.locator('[data-testid^="mapping-target-"]')
    assert.equal(await sources.count(),6)
    await page.getByTestId("mapping-next").click()
    await page.getByTestId("mapping-path-6").waitFor()
    const searchMappings = page.getByLabel("Search transformations")
    await searchMappings.fill("no_such_mapping")
    await text("No matching transformations").waitFor()
    await searchMappings.fill("quantity")
    assert.equal(await sources.count(),4)
    assert.equal(await targets.count(),2)
    await page.getByTestId("object-view-Relationships").click()
    await page.getByTestId("field-mappings-quantity").click()
    assert.equal(await sources.count(),2)
    assert.equal(await targets.count(),1)
    await targets.first().press("Enter")
    assert.match(await page.getByTestId("mapping-detail").innerText(),/InventoryLevel/)
    await page.getByTestId("mapping-clear").click()
    assert.equal(await sources.count(),6)
    await page.getByTestId("object-view-Records").click()
    await page.getByTestId("trace-field-quantity").click()
    assert.equal(await page.getByTestId("trace-record-value").innerText(),"200")
    assert.equal(await sources.count(),2)
    await page.getByTestId("trace-source-unknown").waitFor()
    await page.getByTestId("mapping-path-16").click()
    assert.match(await page.getByTestId("trace-rule").innerText(),/InventoryLevel/)
    await page.getByTestId("trace-source-unknown").waitFor()
    await page.getByTestId("trace-fields").click()
    await page.getByTestId("pick-trace-quantity").click()
    await page.getByTestId("mapping-clear").click()
    await page.getByTestId("trace-field-quantity").waitFor()
    await page.getByTestId("object-view-Relationships").click()
    const party = page.getByTestId("neighbor-out-canon.Party")
    assert.equal(await party.count(),1)
    assert.equal(await party.getByTestId("relation-owner").innerText(),"Owned by")
    assert.equal(await party.getByTestId("relation-custodian").innerText(),"In custody of")
    await page.getByTestId("link-presentation").click()
    await button("Holding → Owned by → Party").waitFor()
    await page.getByTestId("link-presentation").click()
    await party.click()
    assert.equal(await page.getByTestId("object-title").innerText(),"Party")
    await checkDiagram(3)
    await page.getByTestId("object-type-canon.Holding").click()
    assert.equal(await page.getByTestId("rail-studio").getByText("Ontology", {exact:true}).count(), 1)
    const surface = await page.getByTestId("ontology-surface").boundingBox()
    assert.ok(surface && surface.y <= 10, "Ontology should use the top of the workspace")
    await page.getByTestId("ontology-surface").getByTestId("ontology-view").waitFor()
    const ontologyPath = new URL(page.url()).pathname
    assert.match(ontologyPath,/\/studio\/Ontology$/)
    await page.getByTestId("ontology-view-Map").click()
    assert.equal(new URL(page.url()).pathname, ontologyPath)
    await page.getByTestId("node-canon.Holding").waitFor()
    for (const grouping of ["By links","By source","By links"]) {
      const option = page.getByRole("radio", {name:grouping,exact:true})
      if (await option.getAttribute("aria-checked") !== "true")
        await exercise("choice", grouping === "By links" ? "Links" : "Source")
      const geometry = await page.evaluate(() => {
        const nodes = [...document.querySelectorAll('button[data-testid^="node-"]')].map(n => n.firstElementChild!.getBoundingClientRect())
        const paths = [...document.querySelectorAll<SVGPathElement>("svg path[d]")].filter(p => /^M[\d.]+ [\d.]+ [QC]/.test(p.getAttribute("d")!))
        const offsets = paths.flatMap(path => [0,path.getTotalLength()].map(length => {
          const point = path.getPointAtLength(length).matrixTransform(path.getScreenCTM()!)
          return Math.min(...nodes.map(n => {
            const dx = Math.max(n.left - point.x, 0, point.x - n.right)
            const dy = Math.max(n.top - point.y, 0, point.y - n.bottom)
            const outside = Math.hypot(dx, dy)
            if (outside > 0) return outside
            return Math.max(0, Math.min(point.x - n.left, n.right - point.x, point.y - n.top, n.bottom - point.y))
          }))
        }))
        return {count:paths.length, max:Math.max(...offsets)}
      })
      assert.equal(geometry.count,16)
      assert.ok(geometry.max < 1, grouping + " has detached graph lines")
    }
    await page.getByTestId("graph-filters").click()
    await page.getByTestId("show-canon.Delivery").click()
    assert.equal(await page.getByTestId("node-canon.Delivery").count(), 0)
    await page.getByTestId("graph-reset").click()
    await page.getByTestId("node-canon.Delivery").waitFor()
    await page.getByTestId("graph-filters").click()
    assert.equal(await page.getByTestId("graph-reset").count(),0)
    await page.getByTestId("graph-isolate").click()
    await page.getByTestId("node-canon.Item").waitFor()
    assert.equal(await page.getByTestId("node-Order").count(), 0)
    await page.getByTestId("graph-inspect").click()
    await page.getByTestId("object-view-Lineage").click()
    await text("Source mappings").waitFor()
    await page.getByTestId("object-type-Order").click()
    await page.getByTestId("object-view-Records").click()
    await page.getByTestId("record-ORD-1045").click()
    await page.getByTestId("detail-id").waitFor()
    await page.getByTestId("trace-field-Outstanding").click()
    await text("Order value less receipts recorded in the ledger.").waitFor()
    await page.getByTestId("trace-record-history").click()
    await text("The sample includes the order date only. No commit time was recorded.").waitFor()
    await button("Overview").click()
    await page.getByTestId("toggle-object-graph").click()
    await text("Sample references").waitFor()
    for (const id of ["Email", "PDF", "ERP"]) await page.getByTestId("source-node-" + id).waitFor()
    await page.getByTestId("source-node-PDF").click()
    await text("Deposit evidence").waitFor()
    await page.getByTestId("toggle-object-graph").click()
    await button("History").click()
    await text("The sample includes the order date only. No commit time was recorded.").waitFor()
    await button("Overview").click()
    await page.getByTestId("ask-record").click()
    await page.getByTestId("ask-sources").click()
    await text("Deposit by source").waitFor()
    await capture("ontology-assistant")
    await button("Open Lineage").click()
    await button("Status chart").click()
    await text("Status across 6 records").waitFor()
    await button("Close assistant").click()
    await page.getByLabel("Search records").fill("Atlas")
    await page.getByTestId("record-ORD-1045").waitFor({ state: "detached" })
    await page.getByTestId("record-ORD-1044").click()
    await button("Open Automations").click()
    await currentPin("studio-flows", 5)
    await page.getByTestId("page-studio-Automations").or(page.getByTestId("pin-studio-flows").and(page.locator('[aria-current="page"]'))).waitFor()
    await page.getByTestId("automation-worlds").click()
    await page.getByTestId("local-what-if").waitFor()
    await page.getByTestId("what-if-dataset-Expenses").click()
    await page.getByTestId("what-if-field-Expense.total").click()
    await page.getByTestId("pin-E-441").click()
    assert.equal(await page.getByTestId("what-if-baseline").innerText(), "450")
    await page.getByTestId("what-if-value").fill("475")
    assert.equal(await page.getByTestId("what-if-delta").innerText(), "25")
    await capture("fork-scenario")
    await page.getByTestId("discard-what-if").click()
    await page.getByTestId("what-if-baseline").waitFor({ state: "detached" })
    await button("Open Data lake").click()
    await page.getByTestId("data-view-datasets").click()
    await page.getByTestId("dataset-Orders").click()
    await text("ORD-1040").waitFor()
    await capture("bulk")
    await page.getByTestId("dataset-Time entries").click()
    await button("Try changes").click()
    await page.getByLabel("T-104 person", { exact: true }).waitFor()
    const hours = page.getByLabel("T-104 hours", { exact: true })
    await hours.fill("invalid")
    await button("Run checks").click()
    await text("1 of 4 fields held").waitFor()
    await button("Rows").click()
    await hours.fill("6.5")
    await button("Mapping").click()
    await button("Source column").click()
    await page.getByTestId("use-project").click()
    await text("project → TimeEntry.milestone · 3 rows held").waitFor()
    await button("Source column").click()
    await page.getByTestId("use-milestone_id").click()
    await text("milestone_id → TimeEntry.milestone · 0 rows held").waitFor()
    await button("Run checks").click()
    await text("0 of 4 fields held").waitFor()
    await capture("checks")
    await button("Work").click()
    await button("Open Dashboards").click()
    try {
      await page.getByTestId("loading-rows").waitFor()
      await capture("loading")
    } finally { release() }
    await text("No dashboards yet").waitFor()
    writeFileSync(file, code)
    assert.equal(run(["check", file]).id, "collections")
    const apply = (rev: number, reject?: RegExp) => run(["apply", file, db, String(rev)], reject)
    const createStart = performance.now()
    assert.equal(apply(0).revision, 1)
    await page.getByTestId("screen-revision-1").waitFor()
    const linked = await page.context().newPage()
    try {
      await linked.route(ordersEndpoint, route => route.fulfill({status:503,body:"Unavailable"}))
      await linked.goto(url + "dashboards/collections")
      await linked.getByText("Purchasing data unavailable",{exact:true}).first().waitFor()
      await linked.getByTestId("screen-revision-1").waitFor()
      await linked.reload()
      await linked.getByTestId("screen-revision-1").waitFor()
    } finally { await linked.close() }
    assert.equal(await sidebar.getByRole("button", { name: "Collections", exact: true }).count(), 1)
    assert.equal(await page.getByPlaceholder("Search screens").count(), 0)
    await text("$73,400").waitFor()
    assert.equal(await text("Atlas Mills").count(), 0)
    const createVisibleMs = Math.round(performance.now() - createStart)
    await capture("created")
    const next = code.replace("orders, review", "orders, review, chart").replace('orders("open")', 'chart(), orders("open")').replace('"Collections"', '"Cash position"')
      .replace('row("due", "unpaid")', 'row("total", "received", "due")').replace('orders("open")','orders("all")')
    writeFileSync(file, next)
    const updateStart = performance.now()
    assert.equal(apply(1).revision, 2)
    await text("Cash position").waitFor()
    assert.equal(await page.getByTestId("page-operations-dashboard-collections").getAttribute("aria-label"), "Cash position")
    await text("Atlas Mills").waitFor()
    await text("$98,700").waitFor()
    const updateVisibleMs = Math.round(performance.now() - updateStart)
    const action = page.getByRole("button", { name: "Review outstanding orders" })
    const buttonStyle = await action.evaluate(el => ({
      radius: parseFloat(getComputedStyle(el).borderTopLeftRadius),
      width: el.getBoundingClientRect().width,
    }))
    assert.ok(buttonStyle.radius >= 16 && buttonStyle.width < 320, JSON.stringify(buttonStyle))
    await text("Orders by date").waitFor()
    await capture("updated")
    await page.setViewportSize({ width: 390, height: 844 })
    await text("Sample workspace · Local changes only").waitFor()
    await text("Cash position").waitFor()
    await capture("compact")
    await button("Switch spaces").click()
    assert.equal(await button("Screens").count(), 0)
    await text("$172,100 ordered").waitFor()
    await text("$73,400 due").waitFor()
    await capture("switcher")
    await button("Done").click()
    await text("Cash position").waitFor()
    await button("Switch spaces").click()
    const finder = page.getByPlaceholder("Find apps and pages")
    await finder.fill("no matches")
    await text("No matching apps or pages").waitFor()
    await finder.fill("paid")
    await button("Go to Paid").click()
    await text("Atlas Mills").waitFor()
    await button("Switch spaces").click()
    await button("Open Collections").click()
    await button("Paid").click()
    await text("Atlas Mills").waitFor()
    await button("Switch spaces").click()
    await button("Open Dashboards").click()
    await text("Cash position").waitFor()
    await button("Switch spaces").click()
    await page.getByTestId("tab-studio").click()
    await button("Expenses").click()
    await page.getByLabel("E-441 team", { exact: true }).waitFor()
    await button("Switch spaces").click()
    await page.getByTestId("tab-operations").click()
    await text("Cash position").waitFor()
    const reviewPositions = await page.getByRole("button", { name: /^Review ORD-/ })
      .evaluateAll(rows => rows.map(row => Math.round(row.getBoundingClientRect().right)))
    assert.equal(reviewPositions.length, 6)
    assert.equal(new Set(reviewPositions).size, 1)
    for (const label of ["$172,100", "$98,700", "$73,400"]) {
      const box = await text(label).boundingBox()
      assert.ok(box && box.x >= 0 && box.x + box.width <= 391, label)
    }
    await page.setViewportSize({ width: 1440, height: 1000 })
    await button("Open Purchasing").waitFor()
    writeFileSync(file, code)
    apply(1, /Revision conflict/)
    writeFileSync(file, code.replace('"due"', '"secret"'))
    apply(2, /Unknown metric/)
    writeFileSync(file, code.replace('review()', 'fetch("https:\/\/example.org")'))
    apply(2, /Only imported/)
    writeFileSync(file, code + '\nthrow Error("executed")')
    apply(2, /default export/)
    writeFileSync(file, code.replace("orders, review", "orders, review, columns")
      .replace('orders("open")', 'columns(orders("open"), orders("all"))'))
    apply(2, /Duplicate orders/)
    assert.equal(run(["inspect", db])[0].revision, 2)
    assert.equal(Bun.spawnSync([...cli, "source", "collections", db]).stdout.toString(), next)
    const concurrent = join(temp, "merge.db")
    writeFileSync(file, code)
    assert.equal(run(["apply", file, concurrent, "0"]).revision, 1)
    writeFileSync(file, code.replace('"Collections"', '"New title"'))
    assert.equal(run(["apply", file, concurrent, "1"]).revision, 2)
    writeFileSync(file, code.replace('"due"', '"received"'))
    assert.equal(run(["merge", file, concurrent, "1"]).revision, 3)
    const merged = run(["inspect", concurrent])[0]
    assert.equal(merged.title, "New title")
    assert.deepEqual(merged.blocks[0].keys, ["received", "unpaid"])
    await page.getByTestId("screen-revision-2").waitFor()
    await text("Cash position").waitFor()
    const second = code.replace('"collections"', '"second"').replace('"Collections"', '"Follow up"')
      .replace("orders, review", "orders, review, columns, heading, chart")
      .replace('row("due", "unpaid")', 'heading("Weekly review"), columns(row("due", "unpaid"), chart())')
    writeFileSync(file, second)
    assert.equal(apply(0).revision, 1)
    await sidebar.getByRole("button", { name: "Follow up", exact: true }).click()
    assert.equal(await page.getByTestId("screen-list").count(), 0)
    assert.equal(await page.getByTestId("page-operations-dashboard-second").getAttribute("aria-current"), "page")
    assert.equal(await sidebar.getByRole("button", { name: "Screens" }).count(), 0)
    assert.equal(await page.getByRole("button", { name: "Cash position" }).count(), 1)
    await button("Collapse sidebar").click()
    await button("Cash position").click()
    await page.getByTestId("screen-revision-2").waitFor()
    await button("Expand sidebar").click()
    await page.getByTestId("page-operations-dashboard-second").click()
    await page.getByTestId("screen-revision-1").waitFor()
    await text("Weekly review").waitFor()
    await capture("columns")
    const compact = await browser.newPage({viewport:{width:720,height:900}})
    try {
      await compact.route(ordersEndpoint, route => route.fulfill({status:503,body:"Unavailable"}))
      await compact.goto(url + "dashboards/second")
      await compact.getByText("Weekly review",{exact:true}).waitFor()
      await compact.getByTestId("switch-spaces").click()
      await compact.getByTestId("shortcut-dashboard-second").waitFor()
      await compact.getByTestId("shortcut-dashboard-collections").click()
      await compact.getByTestId("screen-revision-2").waitFor()
    } finally { await compact.close() }
    if (pack) {
      const follower = Bun.spawn([...cli, "follow", file, db, "1"], { stdout: "pipe", stderr: "pipe" })
      const output = follower.stdout.getReader()
      const diagnostics = follower.stderr.getReader()
      const event = async (read: ReturnType<typeof output.read>) => {
        const deadline = AbortSignal.timeout(8000)
        const result = await Promise.race([read, new Promise<never>((_, reject) => {
          deadline.addEventListener("abort", () => reject(Error("Watcher timed out")), {once: true})
        })])
        return new TextDecoder().decode(result.value)
      }
      try {
        assert.equal(JSON.parse(await event(output.read())).revision, 1)
        writeFileSync(file, second + "\\nthrow Error()")
        assert.match(await event(diagnostics.read()), /default export/)
        assert.equal(run(["inspect", db])[1].revision, 1)
        writeFileSync(file + ".tmp", second.replace("Weekly review", "Outstanding balances"))
        renameSync(file + ".tmp", file)
        assert.equal(JSON.parse(await event(output.read())).revision, 2)
        await text("Outstanding balances").waitFor()
        const other = join(temp, "other.screen.ts")
        writeFileSync(other, second.replace("Weekly review", "Other revision"))
        run(["apply", other, db, "2"])
        writeFileSync(file, second)
        assert.match(await event(diagnostics.read()), /Revision conflict/)
        await text("Other revision").waitFor()
      } finally {
        follower.kill()
        await follower.exited
      }
    }
    await text("Review outstanding orders").click()
    await page.getByTestId("order-ORD-1045").waitFor()
    assert.equal(await page.getByTestId("work-title").innerText(), "Outstanding")
    assert.equal(await page.getByTestId("order-count").innerText(), "3")
    assert.equal(await text("Atlas Mills").count(), 0)
    const layout = join(temp, "queue.openui")
    writeFileSync(layout, 'root = Screen("queue", "Review queue", "norn", [Metrics(["due"]), Table("orders", "flagged")])')
    assert.equal(run(["apply", layout, db, "0"]).revision, 1)
    await button("Open Dashboards").click()
    await sidebar.getByRole("button", { name: "Review queue", exact: true }).click()
    await page.getByTestId("empty-orders").waitFor()
    assert.equal(await page.getByTestId("screen-list").count(), 0)
    assert.equal(documents, 1)
    await checkBrowserTools(page,!!pack)
    assert.deepEqual(errors, [])
    assert.equal(digest(), before)
    console.log(JSON.stringify({ chrome: browser.version(), documents, webTools:true, createVisibleMs, updateVisibleMs, assetsSha256: before,
      revisions: [1,2], rejected: ["stale", "unknown binding", "fetch", "extra statement", "duplicate nested table"],
      secondScreen: true, navigation: true, compactWidth: 390, theme, buttonStyle, pageErrors: errors }))
  } finally { await browser.close() }
}
