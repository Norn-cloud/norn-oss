function sizeOf(url: URL) {
  const size = Number(url.searchParams.get("bench"))
  return url.pathname === "/studio" && [1000, 10000, 100000, 1000000].includes(size) ? size : 0
}

function pageSize(url: URL) {
  const count = Number(url.searchParams.get("rows"))
  return [50, 100, 200, 500, 1000].includes(count) ? count : 200
}

export function sampleWindow(req: Request, headers: HeadersInit) {
  const ref = req.headers.get("referer")
  const url = new URL(ref && URL.canParse(ref) ? ref : req.url)
  const size = sizeOf(url), limit = pageSize(url)
  let timer: ReturnType<typeof setTimeout>
  return new Response(new ReadableStream({
    start(controller) {
      const emit = (update: number) => controller.enqueue(new TextEncoder().encode("data: " + JSON.stringify({ size, update, limit, eager: size > 0 && url.searchParams.get("mount") === "all" }) + "\n\n"))
      emit(0)
      if (size && url.searchParams.get("manual") !== "1") timer = setTimeout(() => emit(Date.now()), 650)
    },
    cancel() { clearTimeout(timer) },
  }), { headers: { ...headers, "Content-Type": "text/event-stream" } })
}

export function benchmark(url: URL) {
  if (url.searchParams.get("manual") === "1") return ""
  const size = sizeOf(url)
  return size ? "<script>(" + run.toString() + ")(" + size + "," + pageSize(url) + ")</script>" : ""
}

async function run(size: number, limit: number) {
  const report: Record<string, unknown> = { size, limit, viewport: [innerWidth, innerHeight], eager: new URL(location.href).searchParams.get("mount") === "all" }
  const clock = () => performance.now()
  const heap = () => (performance as Performance & {memory?: {usedJSHeapSize: number}}).memory?.usedJSHeapSize
  const frame = () => new Promise<number>(resolve => requestAnimationFrame(resolve))
  const el = (selector: string) => document.querySelector<HTMLElement>(selector)
  const id = (name: string) => el('[data-testid="' + name + '"]')
  const rows = () => document.querySelectorAll<HTMLElement>('[data-testid^="record-ORD-"]')
  const count = () => Number(id("record-count")?.textContent)
  const start = heap()
  const original = window.fetch
  let windows = 0
  window.fetch = new Proxy(original, {
    apply(target, context, args) {
      const arg = args[0]
      if (new URL(arg instanceof Request ? arg.url : String(arg), location.href).pathname === "/__norn/window") windows++
      return Reflect.apply(target, context, args)
    },
  })
  const tasks: number[] = []
  const supported = PerformanceObserver.supportedEntryTypes.includes("longtask")
  const observer = new PerformanceObserver(list => tasks.push(...list.getEntries().map(e => Math.round(e.duration))))
  if (supported) observer.observe({ type: "longtask", buffered: true })
  const until = (label: string, ready: () => unknown) => new Promise<void>((resolve, reject) => {
    if (ready()) return resolve()
    const watch = new MutationObserver(() => {
      if (!ready()) return
      clearTimeout(timer)
      watch.disconnect()
      resolve()
    })
    const timer = setTimeout(() => { watch.disconnect(); reject(Error(label + " timed out")) }, label === "studio" ? 90000 : 5000)
    watch.observe(document.body, { childList: true, characterData: true, subtree: true, attributes: true })
  })
  const painted = () => new Promise<void>(resolve => requestAnimationFrame(() => setTimeout(resolve, 0)))
  async function measure(label: string, act: () => void, ready: () => unknown) {
    const at = clock()
    act()
    await until(label, ready)
    const dom = clock() - at
    await painted()
    report[label] = [Math.round(dom * 10) / 10, Math.round(clock() - at)]
  }
  try {
    await until("studio", () => id("page-studio-Ontology"))
    await painted()
    report.build = document.querySelector<HTMLElement>("[data-norn-build]")?.dataset.nornBuild
    const before = performance.getEntriesByType("resource").length
    await measure("ontology", () => id("page-studio-Ontology")!.click(), () => id("object-type-Order"))
    id("object-type-Order")!.click()
    await until("order type", () => id("object-title")?.textContent === "Order")
    await measure("open", () => id("object-view-Records")!.click(), () => id("record-ORD-1") && count() === limit)
    report.first = Math.round(clock())
    report.rows = rows().length
    report.nodes = document.querySelectorAll("*").length
    const first = id("record-ORD-1")!
    await until("update", () => id("record-ORD-1")?.textContent?.match(/\d{13}/))
    const sent = Number(id("record-ORD-1")?.textContent?.match(/\d{13}/)?.[0])
    await painted()
    report.update = Date.now() - sent
    report.retained = first === id("record-ORD-1")
    let scroller = id("record-ORD-1")!.parentElement!
    while (scroller && scroller.scrollHeight <= scroller.clientHeight + 2) scroller = scroller.parentElement!
    const distance = scroller.scrollHeight - scroller.clientHeight
    const times: number[] = []
    const rect = scroller.getBoundingClientRect()
    let blanks = 0, peak = rows().length
    let last = await frame()
    for (let i = 1; i <= 40; i++) {
      scroller.scrollTop = Math.min(distance, 160 * Math.min(i, 40 - i))
      const now = await frame()
      const hit = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2)
      if (!hit?.closest('[data-testid^="record-ORD-"]')) blanks++
      if (i % 5 === 0) peak = Math.max(peak, rows().length)
      times.push(now - last)
      last = now
    }
    report.blankFrames = blanks
    report.peakRows = peak
    times.sort((a, b) => a - b)
    report.scroll = [Math.round(times[19]!), Math.round(times[37]!), times.filter(n => n > 50).length]
    async function jump(position: number, key: number) {
      scroller.scrollTop = position
      await until("scroll", () => id("record-ORD-" + key))
      await painted()
      const box = id("record-ORD-" + key)!.getBoundingClientRect()
      const port = scroller.getBoundingClientRect()
      if (box.bottom <= port.top || box.top >= port.bottom) throw Error("Row outside scrollport")
    }
    await jump(scroller.scrollHeight, limit)
    report.endMounted = rows().length
    await jump(0, 1)
    const input = el('[aria-label="Search records"]') as HTMLInputElement
    const search = (value: string) => {
      input.focus()
      input.dispatchEvent(new KeyboardEvent("keydown", { key: value || "Backspace", bubbles: true }))
      input.value = value
      input.dispatchEvent(new Event("input", { bubbles: true }))
    }
    await measure("keyFilter", () => search("x"), () => count() === Math.floor((limit + 2) / 6) && id("record-ORD-4") && !id("record-ORD-1"))
    const matches = (key: number, customer: string) => id("detail-id")?.textContent === "ORD-" + key &&
      id("detail-field-Customer")?.textContent === customer
    await measure("filteredDetail", () => id("record-ORD-4")!.click(), () => matches(4, "Cedar Textiles"))
    await measure("clear", () => search(""), () => count() === limit && id("record-ORD-1"))
    await measure("detail", () => id("record-ORD-1")!.click(), () => id("detail-id")?.textContent === "ORD-1")
    await measure("switchDetail", () => id("record-ORD-2")!.click(), () => id("detail-id")?.textContent === "ORD-2")
    await measure("reopen", () => id("record-ORD-1")!.click(), () => id("detail-id")?.textContent === "ORD-1")
    if (size > limit) await measure("lastPage", () => id("last-records")!.click(), () => id("record-ORD-" + (size - limit + 1)) && count() === limit)
    scroller = id("record-ORD-" + (size - limit + 1))!.parentElement!
    while (scroller && scroller.scrollHeight <= scroller.clientHeight + 2) scroller = scroller.parentElement!
    await jump(scroller.scrollHeight, size)
    report.finalRows = rows().length
    await measure("lastDetail", () => id("record-ORD-" + size)!.click(), () => matches(size, "Cedar Textiles"))
    report.heapDelta = start && (heap()! - start || null)
    report.longTasks = supported ? tasks : null
    const all = [...performance.getEntriesByType("navigation"), ...performance.getEntriesByType("resource")] as PerformanceResourceTiming[]
    report.completed = all.length
    report.transfer = all.reduce((n, r) => n + r.transferSize, 0)
    report.listCompleted = all.slice(before + 1).filter(r => r.name.includes("/__norn/window")).map(r => [r.transferSize, r.encodedBodySize])
  } catch (e) { report.error = String(e) }
  window.fetch = original
  report.windowRequests = windows
  observer.disconnect()
  const result = document.createElement("output")
  result.style.cssText = "position:fixed;bottom:0;left:0;right:0;z-index:9999;background:white;color:black;font:13px monospace;padding:10px"
  result.textContent = "BENCH " + JSON.stringify(report)
  document.body.prepend(result)
}
