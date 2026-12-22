import { chromium } from "playwright-core"
import { existsSync, mkdirSync } from "node:fs"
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
const rows = `[...document.querySelectorAll('[data-testid^="order-row-"]')].some(e => e.offsetParent)`
servers.push(serve(here + "blank", 4874, () => null))
sites["Blank page"] = 4874
const copies = { 4875: "v2b", 4878: "v2b+", 4880: "v2k", 4884: "v2~", 4885: "v2b~" }
const open = port => browser.newContext({ viewport: { width: 1280, height: 800 }, ...(copies[port] ? { extraHTTPHeaders: { "x-copy": copies[port] } } : {}) })
const at = port => `http://127.0.0.1:${copies[port] ? 4872 : port}`
sites["Exact 2 with table in TypeScript"] = 4875
servers.push(serve(here + "v3s", 4876, pages3))
sites["Exact 3 split into shared files"] = 4876
servers.push(serve(here + "v3b", 4877, pages3, true))
servers.push(serve(here + "v3k", 4879, pages3)); sites["Exact 3 with table in TypeScript, list kept"] = 4879
if (existsSync(here + "v2k")) { sites["Exact 2 with table in TypeScript, list kept"] = 4880 }
servers.push(serve(here + "v3g", 4881, pages3), serve(here + "v3g", 4882, pages3, true))
sites["Exact 3 split, data in a package"] = 4881; sites["Exact 3 split, data in a package, list requested with the page"] = 4882
for (const s of ["Exact 3", "Exact 3 with table in TypeScript, list kept", "Exact 2 with table in TypeScript, list kept"]) delete sites[s]
for (const [site, port] of [...Object.entries(sites), ["Exact 2 early", 4878], ["Exact 3 early", 4877]]) {
  if (port === 4874) continue
  const context = await open(port), page = await context.newPage(), said = []
  page.on("console", m => said.push(m.text().slice(0, 300))); page.on("pageerror", e => said.push(e.message.slice(0, 300)))
  await page.goto(`${at(port)}/`)
  const loaded = await page.waitForFunction(want => new Function("return " + want)(), rows, { timeout: 10000 }).then(() => true, () => false)
  console.log("CHECK", site, loaded ? "list loads" : "no list", said.join(" | "))
  await context.close()
  if (!loaded) process.exit(1)
}
const turn = run => { const all = Object.entries(sites); return all.map((_, i) => all[(i + run) % all.length]) }
for (let run = 0; run < 2; run++) for (const [site, port] of turn(run)) {
  const context = await open(port)
  const page = await context.newPage()
  page.setDefaultTimeout(15000)
  page.on("console", m => { if (m.type() === "error" && run === 0) console.log(site, "console", m.text().slice(0, 300)) })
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
    await page.goto(`${at(port)}/`)
    await page.waitForFunction(() => globalThis.rowsAt)
    await page.waitForTimeout(300)
    await shot("list")
    if (run === 0) console.log(site, "tab lists mounted", await page.evaluate(() => document.querySelectorAll('[role="tablist"]').length))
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
    const parts = await page.evaluate(() => { const n = performance.getEntriesByType("navigation")[0], r = performance.getEntriesByType("resource"), code = r.filter(e => /\.m?js(\?|$)/.test(e.name) && e.responseEnd < rowsAt), data = r.find(e => e.name.endsWith("/orders.json")); return { "page received": n.responseEnd, "page read": n.domInteractive, "code received": Math.max(n.responseEnd, ...code.map(e => e.responseEnd)), "list asked": data?.startTime ?? 0, "list received": data?.responseEnd ?? 0 } })
    if (run) for (const [k, v] of Object.entries(parts)) add(site, "at " + k, v)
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
    if (run === 0) { await page.goto(`${at(port)}/signin`); await page.waitForTimeout(800); await shot("signin") }
  } catch (e) {
    console.log(site, "run", run, e.message.slice(0, 500)); process.exitCode = 1
    await page.screenshot({ path: `${here}shots/${site.replaceAll(" ", "")}-failed.png` })
    console.log(await page.evaluate(() => [...document.querySelectorAll("[data-testid]")].map(n => n.dataset.testid).slice(0, 90).join(" ")))
    if (run === 0) { await context.close(); delete sites[site]; continue }
  }
  await context.close()
}
for (const [site, table] of Object.entries(seen)) { console.log(`${site}, 25 fresh loads, ms`); for (const [k, v] of Object.entries(table)) console.log(`  ${k}: ${mid(v)}`) }
const slow = { "Exact 2": 4872, "Exact 2 with table in TypeScript": 4875, "Exact 2 with table in TypeScript, list requested with the page": 4878, "Exact 3 with table in TypeScript": 4873, "Exact 3 with table in TypeScript, list requested with the page": 4877, "Exact 3 split into shared files": 4876, "Exact 3 split, data in a package": 4881, "Exact 3 split, data in a package, list requested with the page": 4882 }
for (const [site, port] of Object.entries(slow)) for (const again of [false, true]) try {
  const paint = [], shown = []
  for (let run = 0; run < 1; run++) {
    const context = await open(port), page = await context.newPage()
    const cdp = await context.newCDPSession(page)
    await cdp.send("Network.enable")
    await page.addInitScript(want => { const look = () => { if (new Function("return " + want)()) globalThis.rowsAt = performance.now(); else requestAnimationFrame(look) }; requestAnimationFrame(look) }, rows)
    if (again) { await page.goto(`${at(port)}/signin`); await page.waitForTimeout(500) }
    await cdp.send("Network.emulateNetworkConditions", { offline: false, latency: 40, downloadThroughput: 2.5e6, uploadThroughput: 1.25e6 })
    await page.goto(`${at(port)}/`)
    await page.waitForFunction(() => globalThis.rowsAt)
    await page.waitForTimeout(200)
    paint.push(await page.evaluate(() => performance.getEntriesByName("first-contentful-paint")[0]?.startTime ?? 0)); shown.push(await page.evaluate(() => rowsAt))
    await context.close()
  }
  console.log(`SLOW ${site}, ${again ? "second document" : "first visit"}: first paint ${mid(paint)}, rows ${mid(shown)}`)
} catch (e) { console.log("SLOW", site, e.message.slice(0, 200)); process.exitCode = 1 }
const kinds = { FunctionCall: "script", EvaluateScript: "script", "v8.run": "script", EventDispatch: "script", FireAnimationFrame: "script", RunMicrotasks: "script", TimerFire: "script", MinorGC: "memory", MajorGC: "memory", "V8.GCScavenger": "memory", UpdateLayoutTree: "style", ParseHTML: "script", Layout: "layout", PrePaint: "paint", Paint: "paint", Layerize: "paint", Commit: "paint", UpdateLayer: "paint", CompositeLayers: "paint", HitTest: "layout" }
servers.push(serve(here + "v3b", 4883, pages3, false, true), serve(here + "v3g", 4886, pages3, false, true))
const files = { "Exact 2": 4872, "Exact 2 with 24 orders sent": 4884, "Exact 2 in TypeScript with 24 orders sent": 4885, "Exact 3 with table in TypeScript": 4873, "Exact 3 with 24 orders sent": 4883, "Exact 3 split with 24 orders sent": 4886, "Exact 3 split, data in a package": 4881 }
for (const [site, port] of Object.entries(files)) {
  const sums = {}
  for (let run = 0; run < 12; run++) {
    const context = await open(port), page = await context.newPage(), cdp = await context.newCDPSession(page), events = []
    await page.addInitScript(() => { const seen = () => { if (!globalThis.inPage && document.querySelector('[data-testid^="order-row-"]')) { globalThis.inPage = performance.now(); performance.mark("inPage") } }; new MutationObserver(seen).observe(document, { childList: true, subtree: true, attributes: true }) })
    await page.addInitScript(want => { const f = () => { if (new Function("return " + want)()) { const n = new MessageChannel(); n.port1.onmessage = () => { performance.mark("s1"); globalThis.started = 1 }; n.port2.postMessage(0) } else requestAnimationFrame(f) }; requestAnimationFrame(f) }, rows)
    cdp.on("Tracing.dataCollected", e => events.push(...e.value))
    await cdp.send("Tracing.start", { transferMode: "ReportEvents", traceConfig: { includedCategories: ["devtools.timeline", "blink.user_timing", "v8", "disabled-by-default-devtools.timeline", "disabled-by-default-v8.compile"] } })
    await page.goto(`${at(port)}/`); await page.waitForFunction(() => globalThis.started); await page.waitForTimeout(60)
    const got = await page.evaluate(() => performance.getEntriesByType("resource").find(e => e.name.endsWith("/orders.json"))?.responseEnd ?? 0), s1At = await page.evaluate(() => performance.getEntriesByName("s1")[0].startTime)
    const ended = new Promise(r => cdp.once("Tracing.tracingComplete", r)); await cdp.send("Tracing.end"); await ended
    const inPage = await page.evaluate(() => globalThis.inPage ?? 0); (sums["rows in page"] ??= []).push(inPage); (sums["rows ready to paint"] ??= []).push(s1At)
    const s1 = events.find(e => e.name === "s1"), zero = s1.ts - s1At * 1000, names = { ...kinds, "v8.compile": "compile", "v8.compileModule": "compile", ParseHTML: "parse", ParseAuthorStyleSheet: "parse" }
    { const longest = Math.max(...events.filter(e => e.ph === "X" && e.name === "RunTask" && e.tid === s1.tid && e.pid === s1.pid && e.ts >= zero + got * 1000 && e.ts < s1.ts).map(e => e.dur / 1000)); (sums["after list: longest task"] ??= []).push(longest) }
    if (run === 99) {
      const threads = new Map(events.filter(e => e.name === "thread_name").map(e => [`${e.pid}/${e.tid}`, e.args.name]))
      console.log("TIMELINE", site, "list", got.toFixed(1), "in page", inPage.toFixed(1), "s1", s1At.toFixed(1))
      for (const e of events.filter(e => e.ph === "X" && e.dur >= 3000 && e.ts >= zero && e.ts < s1.ts && e.pid === s1.pid).sort((a, b) => a.ts - b.ts)) console.log("  ", ((e.ts - zero) / 1000).toFixed(1), (e.dur / 1000).toFixed(1), e.tid === s1.tid ? "main" : threads.get(`${e.pid}/${e.tid}`) ?? e.tid, e.name, (e.args?.data?.url ?? e.args?.data?.functionName ?? "").slice(-60))
      for (const e of events.filter(e => e.ph !== "X" && e.pid === s1.pid && e.ts >= zero && e.ts <= s1.ts && /Paint|Frame|markDOM|Load|Font|Block/.test(e.name))) console.log("  ", ((e.ts - zero) / 1000).toFixed(1), e.ph, e.name)
    }
    for (const [part, a0, b0] of [["before list", zero, zero + got * 1000], ["after list", zero + got * 1000, s1.ts]]) {
      const main = events.filter(e => e.ph === "X" && e.tid === s1.tid && e.pid === s1.pid && names[e.name] && e.ts + e.dur > a0 && e.ts < b0).sort((a, b) => a.ts - b.ts || b.dur - a.dur), total = {}, stack = []
      const spend = (k, us) => { total[k] = (total[k] ?? 0) + us / 1000 }
      for (const e of main) { const a = Math.max(e.ts, a0), b = Math.min(e.ts + e.dur, b0); while (stack.length && stack.at(-1).b <= a) stack.pop(); if (stack.length) spend(stack.at(-1).kind, a - Math.min(b, stack.at(-1).b)); spend(names[e.name], b - a); stack.push({ kind: names[e.name], b }) }
      const all = (b0 - a0) / 1000; let busy = 0
      for (const k of ["parse", "compile", "script", "style", "layout", "paint", "memory"]) { (sums[`${part}: ${k}`] ??= []).push(total[k] ?? 0); busy += total[k] ?? 0 }
      ;(sums[`${part}: waiting`] ??= []).push(all - busy); (sums[`${part}: all`] ??= []).push(all)
    }
    await context.close()
  }
  console.log(`TRACE start ${site}`); for (const [k, v] of Object.entries(sums)) console.log(`  ${k}: ${mid(v)}`)
}
for (const [site, port] of Object.entries(files)) try {
  const sums = {}
  for (let run = 0; run < 1; run++) {
    const context = await open(port), page = await context.newPage()
    const cdp = await context.newCDPSession(page)
    await page.goto(`${at(port)}/`); await page.waitForFunction(want => new Function("return " + want)(), rows); await page.waitForTimeout(300)
    const nav = id => page.locator(`[data-testid="page-operations-${id}"], [data-testid="applet-${id}"], [data-testid="pin-operations-${id}"]`).first()
    const steps = [["page switch, first", nav("Flagged"), title("lagged")], ["page switch, later", nav("Orders"), title("Orders") + " || " + title("orders")], ["record, first", page.getByText("PO-2399", { exact: true }).first(), `document.querySelector('[data-testid^="order-detail-"]')`], ["back to list", page.getByTestId("back-orders"), rows]]
    const profiled = run % 2 === 1
    if (profiled) { await cdp.send("Profiler.enable"); await cdp.send("Profiler.setSamplingInterval", { interval: 100 }) }
    for (const [name, target, want] of steps) {
      await page.evaluate(want => { const ok = new Function("return " + want); globalThis.done = 0; addEventListener("pointerdown", () => performance.mark("t0"), { capture: true, once: true }); addEventListener("click", () => { performance.mark("c0"); const f = () => { if (ok()) { const n = new MessageChannel(); n.port1.onmessage = () => { performance.mark("c1"); globalThis.done = 1 }; n.port2.postMessage(0) } else requestAnimationFrame(f) }; requestAnimationFrame(f) }, { capture: true, once: true }) }, want)
      const put = (k, v) => ((sums[`${name}: ${k}`] ??= [])).push(v)
      if (profiled) {
        await cdp.send("Profiler.start"); await target.click(); await page.waitForFunction(() => globalThis.done)
        const p = (await cdp.send("Profiler.stop")).profile, by = new Map(p.nodes.map(n => [n.id, n])), own = {}
        p.samples.forEach((id, i) => { const { url, functionName: f } = by.get(id).callFrame; const at = f === "(garbage collector)" ? "memory" : url.includes("app-modules/") || url.includes("assets/app.") || url.includes("ts-body") ? "ours" : url.startsWith("http") || url.startsWith("wasm") ? "Exact" : f.startsWith("(") ? "" : "browser calls"; if (at) own[at] = (own[at] ?? 0) + p.timeDeltas[i] / 1000 })
        for (const k of ["ours", "Exact", "browser calls", "memory"]) put(`profile ${k}`, own[k] ?? 0)
      } else {
        const events = []; const take = e => events.push(...e.value); cdp.on("Tracing.dataCollected", take)
        await cdp.send("Tracing.start", { transferMode: "ReportEvents", traceConfig: { includedCategories: ["devtools.timeline", "blink.user_timing", "v8", "disabled-by-default-devtools.timeline"] } })
        await target.click(); await page.waitForFunction(() => globalThis.done); await page.waitForTimeout(60)
        const ended = new Promise(r => cdp.once("Tracing.tracingComplete", r)); await cdp.send("Tracing.end"); await ended; cdp.off("Tracing.dataCollected", take)
        const c0 = events.find(e => e.name === "c0"), c1 = events.find(e => e.name === "c1"); if (!c0 || !c1) { console.log("no marks", site, name); continue }
        const main = events.filter(e => e.ph === "X" && e.tid === c0.tid && e.pid === c0.pid && kinds[e.name] && e.ts + e.dur > c0.ts && e.ts < c1.ts).sort((a, b) => a.ts - b.ts || b.dur - a.dur)
        const total = {}, open = []
        const spend = (kind, us) => { total[kind] = (total[kind] ?? 0) + us / 1000 }
        for (const e of main) { const a = Math.max(e.ts, c0.ts), b = Math.min(e.ts + e.dur, c1.ts); while (open.length && open.at(-1).b <= a) open.pop(); if (open.length) spend(open.at(-1).kind, -(Math.min(b, open.at(-1).b) - a)); spend(kinds[e.name], b - a); open.push({ kind: kinds[e.name], b }) }
        const all = (c1.ts - c0.ts) / 1000; let busy = 0
        for (const k of ["script", "style", "layout", "paint", "memory"]) { put(`trace ${k}`, total[k] ?? 0); busy += total[k] ?? 0 }
        put("trace waiting", all - busy); put("trace all", all)
      }
      await page.waitForTimeout(150)
    }
    await context.close()
  }
  console.log(`TRACE ${site}`); for (const [k, v] of Object.entries(sums)) console.log(`  ${k}: ${mid(v)}`)
} catch (e) { console.log("TRACE", site, e.message.slice(0, 200)); process.exitCode = 1 }
await browser.close(); servers.forEach(s => s.close())
