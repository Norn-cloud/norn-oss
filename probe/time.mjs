import { chromium } from "playwright-core"
import http from "node:http"
import { readFileSync, existsSync, statSync } from "node:fs"
import { extname, join } from "node:path"
import { brotliCompressSync } from "node:zlib"
const root = new URL("./site/", import.meta.url).pathname
const types = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css", ".json": "application/json" }
const server = http.createServer((q, s) => {
  let p = join(root, decodeURIComponent(new URL(q.url, "http://x").pathname))
  if (!existsSync(p) || statSync(p).isDirectory()) p = existsSync(join(p, "index.html")) ? join(p, "index.html") : ""
  if (!p) { s.writeHead(404); return s.end() }
  s.writeHead(200, { "content-type": types[extname(p)] ?? "application/octet-stream", "content-encoding": "br" })
  s.end(brotliCompressSync(readFileSync(p)))
}).listen(4871)
const report = p => {
  const self = new Map(), by = new Map(p.nodes.map(n => [n.id, n]))
  p.samples.forEach((id, i) => { const f = by.get(id).callFrame, k = `${f.functionName || "(anonymous)"} ${f.url.split("/").pop()}:${f.lineNumber + 1}:${f.columnNumber}`; self.set(k, (self.get(k) ?? 0) + p.timeDeltas[i] / 1000) })
  console.log("first tab, self time ms"); for (const [k, v] of [...self].sort((a, b) => b[1] - a[1]).slice(0, 16)) console.log(`  ${v.toFixed(1)} ${k}`)
}
const mid = a => { const s = [...a].sort((x, y) => x - y); return `median ${s[Math.floor(s.length / 2)].toFixed(1)} worst ${s.at(-1).toFixed(1)}` }
const browser = await chromium.launch({ channel: "chrome", headless: true })
for (const slow of [1, 4]) {
  const seen = {}
  const add = (k, v) => (seen[k] ??= []).push(v)
  for (let run = 0; run < 20; run++) {
    const context = await browser.newContext({ viewport: { width: 1280, height: 800 } })
    const page = await context.newPage()
    page.on("pageerror", e => { console.log("page error", e.message); process.exitCode = 1 })
    const cdp = await context.newCDPSession(page)
    await cdp.send("Emulation.setCPUThrottlingRate", { rate: slow })
    await page.addInitScript(() => {
      globalThis.clicks = []
      new PerformanceObserver(l => { for (const e of l.getEntries()) if (e.interactionId) clicks.push([e.name, e.processingEnd - e.processingStart, e.duration]) }).observe({ type: "event", durationThreshold: 16, buffered: true })
      const look = () => { if (document.querySelector('[data-testid="r-0"]')) globalThis.rowsAt = performance.now(); else requestAnimationFrame(look) }
      requestAnimationFrame(look)
    })
    await page.goto("http://127.0.0.1:4871/")
    await page.waitForFunction(() => globalThis.rowsAt)
    add("first paint", await page.evaluate(() => performance.getEntriesByName("first-contentful-paint")[0]?.startTime ?? 0))
    add("rows shown", await page.evaluate(() => rowsAt))
    const act = async (name, id, want) => {
      await page.evaluate(([id, want]) => {
        const el = document.querySelector(`[data-testid="${id}"]`)
        globalThis.work = 0; globalThis.ready = undefined
        let t0
        const start = () => { t0 = performance.now(); queueMicrotask(() => 0); const c = new MessageChannel(); c.port1.onmessage = () => { globalThis.work = performance.now() - t0 }; c.port2.postMessage(0)
          const f = () => { if (document.querySelector(want)) requestAnimationFrame(() => { globalThis.ready = performance.now() - t0 }); else requestAnimationFrame(f) }; requestAnimationFrame(f) }
        addEventListener("click", start, { capture: true, once: true })
      }, [id, want])
      await page.click(`[data-testid="${id}"]`)
      await page.waitForFunction(() => globalThis.ready !== undefined)
      add(name + " work", await page.evaluate(() => work)); add(name + " to frame", await page.evaluate(() => ready))
    }
    const profiled = run === 19
    if (profiled) { await cdp.send("Profiler.enable"); await cdp.send("Profiler.setSamplingInterval", { interval: 200 }); await cdp.send("Profiler.start") }
    await act("first tab", "t-open", '[data-testid="t-open"][aria-selected="true"]')
    if (profiled) report((await cdp.send("Profiler.stop")).profile)
    await act("second tab", "t-all", '[data-testid="t-all"][aria-selected="true"]')
    await act("third tab", "t-open", '[data-testid="t-open"][aria-selected="true"]')
    add("elements", await page.evaluate(() => document.querySelectorAll("*").length))
    await act("record", "r-1", "h1")
    await context.close()
  }
  console.log(`CPU slowdown ${slow}x, 20 fresh contexts, ms`)
  for (const [k, v] of Object.entries(seen)) console.log(`  ${k}: ${mid(v)}`)
}
await browser.close(); server.close()
