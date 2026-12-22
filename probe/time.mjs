import { chromium } from "playwright-core"
import { mkdirSync } from "node:fs"
import { serve } from "./serve.mjs"
const here = new URL(".", import.meta.url).pathname
mkdirSync(here + "shots", { recursive: true })
const servers = [
  serve(here + "v3", 4871, p => p.startsWith("/operations/") ? "routes/1.html" : p.startsWith("/orders/") ? "routes/2.html" : null),
  serve(here + "v2", 4872, p => p === "/signin" || p.startsWith("/operations/") || p.startsWith("/orders/") ? "index.html" : null),
]
const sites = { "Exact 3": 4871, "Exact 2": 4872 }
const mid = a => { const s = [...a].sort((x, y) => x - y); return `median ${s[Math.floor(s.length / 2)].toFixed(1)} worst ${s.at(-1).toFixed(1)}` }
const browser = await chromium.launch({ channel: "chrome", headless: true })
const seen = {}
const add = (site, k, v) => ((seen[site] ??= {})[k] ??= []).push(v)
const title = w => `(document.querySelector('[data-testid="work-title"]')?.textContent ?? "").includes(${JSON.stringify(w)})`
const rows = `document.querySelector('[data-testid^="order-row-"]')`
for (let run = 0; run < 21; run++) for (const [site, port] of Object.entries(sites)) {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 } })
  const page = await context.newPage()
  page.setDefaultTimeout(15000)
  page.on("pageerror", e => { console.log(site, "page error", e.message.slice(0, 300)); process.exitCode = 1 })
  const cdp = await context.newCDPSession(page)
  let bytes = 0; const files = new Map()
  await cdp.send("Network.enable")
  cdp.on("Network.responseReceived", e => files.set(e.requestId, e.response.url.replace(/^http:..[^/]*/, "")))
  cdp.on("Network.loadingFinished", e => { bytes += e.encodedDataLength; if (run === 1) console.log(site, Math.round(e.encodedDataLength), files.get(e.requestId)) })
  await page.addInitScript(want => { const look = () => { if (new Function("return " + want)()) globalThis.rowsAt = performance.now(); else requestAnimationFrame(look) }; requestAnimationFrame(look) }, rows)
  const shot = name => run === 0 ? page.screenshot({ path: `${here}shots/${site.replace(" ", "")}-${name}.png` }) : null
  try {
    await page.goto(`http://127.0.0.1:${port}/`)
    await page.waitForFunction(() => globalThis.rowsAt)
    await page.waitForTimeout(300)
    await shot("list")
    const base = { bytes, fcp: await page.evaluate(() => performance.getEntriesByName("first-contentful-paint")[0]?.startTime ?? 0), rows: await page.evaluate(() => rowsAt), mounted: await page.evaluate(() => document.querySelectorAll('[data-testid^="order-row-"]').length), elements: await page.evaluate(() => document.querySelectorAll("*").length) }
    const act = async (name, target, want) => {
      await page.evaluate(want => {
        const ok = new Function("return " + want)
        globalThis.done = undefined
        const start = () => { const t0 = performance.now(); let work; const c = new MessageChannel(); c.port1.onmessage = () => { work = performance.now() - t0 }; c.port2.postMessage(0)
          const f = () => { if (ok()) { const n = new MessageChannel(); n.port1.onmessage = () => { globalThis.done = [work, performance.now() - t0] }; n.port2.postMessage(0) } else requestAnimationFrame(f) }; requestAnimationFrame(f) }
        addEventListener("click", start, { capture: true, once: true })
      }, want)
      await target.click()
      await page.waitForFunction(() => globalThis.done)
      const [work, painted] = await page.evaluate(() => done)
      if (run) { add(site, name + ", work", work); add(site, name + ", painted", painted) }
      await page.waitForTimeout(150)
    }
    if (run) { add(site, "bytes received", base.bytes); add(site, "first paint", base.fcp); add(site, "rows shown", base.rows); add(site, "rows in page", base.mounted); add(site, "elements", base.elements) }
    const nav = id => page.locator(`[data-testid="page-operations-${id}"], [data-testid="applet-${id}"], [data-testid="pin-operations-${id}"]`).first()
    await act("page switch, first", nav("Outstanding"), title("Outstanding"))
    await shot("outstanding")
    await act("page switch, later", nav("Orders"), title("Orders") + " || " + title("orders"))
    await act("record, first", page.getByText("PO-2399", { exact: true }).first(), `document.querySelector('[data-testid^="order-detail-"]')`)
    await shot("record")
    await act("back to list", page.getByTestId("back-orders"), rows)
    await act("record, later", page.getByText("PO-2397", { exact: true }).first(), `document.querySelector('[data-testid^="order-detail-"]')`)
    if (run === 0) { await page.goto(`http://127.0.0.1:${port}/signin`); await page.waitForTimeout(800); await shot("signin") }
  } catch (e) {
    console.log(site, "run", run, e.message.slice(0, 500)); process.exitCode = 1
    await page.screenshot({ path: `${here}shots/${site.replace(" ", "")}-failed.png` })
    console.log(await page.evaluate(() => [...document.querySelectorAll("[data-testid]")].map(n => n.dataset.testid).slice(0, 90).join(" ")))
    if (run === 0) { await context.close(); delete sites[site]; continue }
  }
  await context.close()
}
for (const [site, table] of Object.entries(seen)) { console.log(`${site}, 20 fresh loads, ms`); for (const [k, v] of Object.entries(table)) console.log(`  ${k}: ${mid(v)}`) }
await browser.close(); servers.forEach(s => s.close())
