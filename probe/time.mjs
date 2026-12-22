import { chromium } from "playwright-core"
import { mkdirSync } from "node:fs"
import { serve } from "./serve.mjs"
const here = new URL(".", import.meta.url).pathname
mkdirSync(here + "shots", { recursive: true })
const servers = [
  serve(here + "v3", 4871, p => p.startsWith("/operations/") ? "routes/1.html" : p.startsWith("/orders/") ? "routes/2.html" : null),
  serve(here + "v2", 4872, p => p === "/signin" || p.startsWith("/operations/") || p.startsWith("/orders/") ? "index.html" : null),
]
const pages3 = p => p.startsWith("/operations/") ? "routes/1.html" : p.startsWith("/orders/") ? "routes/2.html" : null
servers.push(serve(here + "v3b", 4873, pages3))
const sites = { "Exact 3 with table in TypeScript": 4873, "Exact 3": 4871, "Exact 2": 4872 }
const report = (label, p) => {
  const self = new Map(), total = new Map(), by = new Map(p.nodes.map(n => [n.id, n])), up = new Map()
  for (const n of p.nodes) for (const c of n.children ?? []) up.set(c, n.id)
  const key = n => `${n.callFrame.functionName || "(anon)"} ${n.callFrame.url.split("/").pop().slice(0, 14)}:${n.callFrame.lineNumber + 1}:${n.callFrame.columnNumber}`
  p.samples.forEach((id, i) => { const d = p.timeDeltas[i] / 1000, own = key(by.get(id)); self.set(own, (self.get(own) ?? 0) + d); const met = new Set(); for (let at = id; at; at = up.get(at)) { const k = key(by.get(at)); if (!met.has(k)) { met.add(k); total.set(k, (total.get(k) ?? 0) + d) } } })
  const top = (m, n) => [...m].filter(([k]) => !k.startsWith("(idle)")).sort((a, b) => b[1] - a[1]).slice(0, n).map(([k, v]) => `${v.toFixed(1)} ${k}`).join(" | ")
  console.log(`PROFILE ${label}\n  self: ${top(self, 14)}\n  total: ${top(total, 18)}`)
}
const mid = a => { const s = [...a].sort((x, y) => x - y); return `median ${s[Math.floor(s.length / 2)].toFixed(1)} worst ${s.at(-1).toFixed(1)}` }
const browser = await chromium.launch({ channel: "chrome", headless: true })
const seen = {}
const add = (site, k, v) => ((seen[site] ??= {})[k] ??= []).push(v)
const title = w => `(document.querySelector('[data-testid="work-title"]')?.textContent ?? "").includes(${JSON.stringify(w)})`
const rows = `document.querySelector('[data-testid^="order-row-"]')`
servers.push(serve(here + "blank", 4874, () => null))
sites["Blank page"] = 4874
const turn = run => { const all = Object.entries(sites); return all.map((_, i) => all[(i + run) % all.length]) }
for (let run = 0; run < 21; run++) for (const [site, port] of turn(run)) {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 } })
  const page = await context.newPage()
  page.setDefaultTimeout(15000)
  page.on("pageerror", e => { console.log(site, "page error", e.message.slice(0, 300)); process.exitCode = 1 })
  const cdp = await context.newCDPSession(page)
  let bytes = 0; const files = new Map()
  await cdp.send("Network.enable"); await cdp.send("Performance.enable"); await cdp.send("Profiler.enable"); await cdp.send("Profiler.setSamplingInterval", { interval: 100 })
  const cost = async () => Object.fromEntries((await cdp.send("Performance.getMetrics")).metrics.map(m => [m.name, m.value]))
  const split = (name, a, b) => { for (const k of ["ScriptDuration", "RecalcStyleDuration", "LayoutDuration"]) add(site, `${name}: ${k.replace("Duration", "").toLowerCase()}`, (b[k] - a[k]) * 1000); add(site, `${name}: layouts`, b.LayoutCount - a.LayoutCount) }
  const profile = false
  if (profile) await cdp.send("Profiler.start")
  cdp.on("Network.responseReceived", e => files.set(e.requestId, e.response.url.replace(/^http:..[^/]*/, "")))
  cdp.on("Network.loadingFinished", e => { bytes += e.encodedDataLength; if (run === 1 && !(files.get(e.requestId) ?? "data:").startsWith("data:")) console.log(site, Math.round(e.encodedDataLength), files.get(e.requestId)) })
  await page.addInitScript(want => { const look = () => { if (new Function("return " + want)()) globalThis.rowsAt = performance.now(); else requestAnimationFrame(look) }; requestAnimationFrame(look) }, rows)
  const shot = name => run === 0 ? page.screenshot({ path: `${here}shots/${site.replaceAll(" ", "")}-${name}.png` }) : null
  try {
    await page.goto(`http://127.0.0.1:${port}/`)
    await page.waitForFunction(() => globalThis.rowsAt)
    await page.waitForTimeout(300)
    await shot("list")
    if (profile) report(site + " start", (await cdp.send("Profiler.stop")).profile)
    else if (run) split("start", { ScriptDuration: 0, RecalcStyleDuration: 0, LayoutDuration: 0, LayoutCount: 0 }, await cost())
    const base = { bytes, fcp: await page.evaluate(() => performance.getEntriesByName("first-contentful-paint")[0]?.startTime ?? 0), rows: await page.evaluate(() => rowsAt), mounted: await page.evaluate(() => document.querySelectorAll('[data-testid^="order-row-"]').length), elements: await page.evaluate(() => document.querySelectorAll("*").length) }
    const act = async (name, target, want) => {
      await page.evaluate(want => {
        const ok = new Function("return " + want)
        globalThis.done = undefined
        const start = () => { const t0 = performance.now(); let work; const c = new MessageChannel(); c.port1.onmessage = () => { work = performance.now() - t0 }; c.port2.postMessage(0)
          const f = () => { if (ok()) { const n = new MessageChannel(); n.port1.onmessage = () => { globalThis.done = [work, performance.now() - t0] }; n.port2.postMessage(0) } else requestAnimationFrame(f) }; requestAnimationFrame(f) }
        addEventListener("click", start, { capture: true, once: true })
      }, want)
      const before = await cost()
      if (profile) await cdp.send("Profiler.start")
      await target.click()
      await page.waitForFunction(() => globalThis.done)
      if (profile) report(site + " " + name, (await cdp.send("Profiler.stop")).profile)
      else if (run) split(name, before, await cost())
      const [work, painted] = await page.evaluate(() => done)
      if (run) { add(site, name + ", work", work); add(site, name + ", painted", painted) }
      await page.waitForTimeout(150)
    }
    if (run) { add(site, "bytes received", base.bytes); add(site, "first paint", base.fcp); add(site, "rows shown", base.rows); add(site, "rows in page", base.mounted); add(site, "elements", base.elements) }
    if (port === 4874) { await context.close(); continue }
    const nav = id => page.locator(`[data-testid="page-operations-${id}"], [data-testid="applet-${id}"], [data-testid="pin-operations-${id}"]`).first()
    await act("page switch, first", nav("Flagged"), title("lagged"))
    await shot("flagged")
    await act("page switch, later", nav("Orders"), title("Orders") + " || " + title("orders"))
    await act("record, first", page.getByText("PO-2399", { exact: true }).first(), `document.querySelector('[data-testid^="order-detail-"]')`)
    await shot("record")
    await act("back to list", page.getByTestId("back-orders"), rows)
    await act("record, later", page.getByText("PO-2397", { exact: true }).first(), `document.querySelector('[data-testid^="order-detail-"]')`)
    if (run === 0) { await page.goto(`http://127.0.0.1:${port}/signin`); await page.waitForTimeout(800); await shot("signin") }
  } catch (e) {
    console.log(site, "run", run, e.message.slice(0, 500)); process.exitCode = 1
    await page.screenshot({ path: `${here}shots/${site.replaceAll(" ", "")}-failed.png` })
    console.log(await page.evaluate(() => [...document.querySelectorAll("[data-testid]")].map(n => n.dataset.testid).slice(0, 90).join(" ")))
    if (run === 0) { await context.close(); delete sites[site]; continue }
  }
  await context.close()
}
for (const [site, table] of Object.entries(seen)) { console.log(`${site}, 20 fresh loads, ms`); for (const [k, v] of Object.entries(table)) console.log(`  ${k}: ${mid(v)}`) }
await browser.close(); servers.forEach(s => s.close())
