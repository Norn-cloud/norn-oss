type Sheet = { replaceSync(text: string): void }
type Listen = (name: string, act: (event: { persisted?: boolean }) => void) => void
type Page = {
  document?: { documentElement: { toggleAttribute(name: string, force: boolean): boolean }; adoptedStyleSheets: Sheet[]
    visibilityState: string; addEventListener: Listen }
  CSSStyleSheet?: new () => Sheet
  addEventListener?: Listen
  location?: { reload(): void }
}
type Clock = { now: () => number; wait: (ms: number) => Promise<unknown> }

const veil = "data-norn-away"
const away = 20_000
const patience = 10_000
const pause = 1_000
const real: Clock = { now: Date.now, wait: ms => new Promise(resolve => setTimeout(resolve, ms)) }

export function guardReturn(same: (restored: boolean) => Promise<boolean>, page = globalThis as unknown as Page, { now, wait }: Clock = real) {
  const { document, CSSStyleSheet: Styles, location } = page
  if (!document || !Styles || !location || !page.addEventListener) return
  const sheet = new Styles()
  sheet.replaceSync(`:root[${veil}], :root[${veil}] *, :root[${veil}] *::backdrop { visibility: hidden !important }`)
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet]
  let veiled = false, strict = false
  const hide = (hidden: boolean) => document.documentElement.toggleAttribute(veil, veiled = hidden)
  let left = document.visibilityState === "hidden" ? now() : 0, visit = 0

  async function judge() {
    const own = ++visit, end = now() + patience
    hide(true)
    while (own === visit && now() < end) {
      const answer = await Promise.race([same(strict).catch(() => undefined), wait(end - now())])
      if (own !== visit) return
      if (answer === true) {
        strict = false
        return void hide(false)
      }
      if (answer === false) break
      await wait(Math.min(pause, end - now()))
    }
    if (own === visit) location!.reload()
  }

  page.addEventListener("pagehide", ({ persisted }) => {
    if (!persisted) return
    strict = true
    hide(true)
  })
  page.addEventListener("pageshow", ({ persisted }) => { if (persisted) void judge() })
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "hidden") {
      const since = left = now()
      visit++
      void wait(away).then(() => { if (left === since) hide(true) })
      return
    }
    const long = left && now() - left >= away
    left = 0
    if (long || veiled) void judge()
  })
}
