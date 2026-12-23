type Sheet = { replaceSync(text: string): void }
type Listen = (name: string, act: (event: { persisted?: boolean }) => void) => void
type Notice = { textContent: string | null; setAttribute(name: string, value: string): void; append(part: Notice): void; addEventListener(name: string, act: () => void): void; remove(): void }
type Page = {
  document?: { documentElement: { toggleAttribute(name: string, force: boolean): boolean; append(notice: Notice): void }; adoptedStyleSheets: Sheet[]
    visibilityState: string; activeElement?: { focus?(options: { preventScroll: boolean }): void } | null; createElement(name: string): Notice; addEventListener: Listen }
  CSSStyleSheet?: new () => Sheet
  addEventListener?: Listen
  location?: { reload(): void }
}
type Clock = { now: () => number; wait: (ms: number) => Promise<unknown> }

const veil = "data-norn-away", sign = "data-norn-checking"
const away = 20_000
const patience = 10_000
const pause = 1_000
const quiet = 600
const enough = 15_000
const real: Clock = { now: Date.now, wait: ms => new Promise(resolve => setTimeout(resolve, ms)) }

export function guardReturn(same: (restored: boolean) => Promise<boolean>, say: (text: string) => string, page = globalThis as unknown as Page, { now, wait }: Clock = real) {
  const { document, CSSStyleSheet: Styles, location } = page
  if (!document || !Styles || !location || !page.addEventListener) return
  const sheet = new Styles()
  sheet.replaceSync(`:root[${veil}], :root[${veil}] *, :root[${veil}] *::backdrop { visibility: hidden !important }
:root[${veil}] > [${sign}] { visibility: visible !important; position: fixed; inset: 0; margin: auto; width: fit-content; height: fit-content; padding: 0.75em 1em; border-radius: 0.5em; background: #1f1f1f; color: #fff; font-family: system-ui; font-size: 0.875rem }
:root[${veil}] > [${sign}] > * { visibility: visible !important }
:root[${veil}] > [${sign}] > button { margin-inline-start: 0.75em; padding: 0.25em 0.75em; border-width: 1px; border-style: solid; border-color: #fff; border-radius: 0.5em; background: transparent; color: inherit; font: inherit; cursor: pointer }`)
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet]
  let veiled = false, strict = false, shown: Notice | undefined, focused: typeof document.activeElement
  let left = document.visibilityState === "hidden" ? now() : 0, visit = 0

  function hide() {
    if (!veiled) focused = document!.activeElement
    veiled = document!.documentElement.toggleAttribute(veil, true)
  }
  function show() {
    shown?.remove()
    shown = undefined
    veiled = strict = document!.documentElement.toggleAttribute(veil, false)
    focused?.focus?.({ preventScroll: true })
    focused = undefined
  }
  async function explain(own: number) {
    await wait(quiet)
    if (own !== visit) return
    shown?.remove()
    const box = shown = document!.createElement("div"), line = document!.createElement("span")
    box.setAttribute(sign, "")
    line.setAttribute("role", "status")
    box.append(line)
    document!.documentElement.append(box)
    line.textContent = say("Checking your account…")
    await wait(enough - quiet)
    if (own !== visit) return
    const button = document!.createElement("button")
    button.setAttribute("type", "button")
    button.textContent = say("Reload")
    button.addEventListener("click", () => location!.reload())
    box.append(button)
  }

  async function judge() {
    const own = ++visit
    hide()
    void explain(own)
    while (own === visit) {
      const asked = same(strict).then(answer => {
        if (own !== visit) return
        visit++
        if (answer) show()
        else location!.reload()
      }, () => {})
      await Promise.race([asked, wait(patience)])
      if (own === visit) await wait(pause)
    }
  }

  page.addEventListener("pagehide", ({ persisted }) => {
    if (!persisted) return
    visit++
    strict = true
    hide()
  })
  page.addEventListener("pageshow", ({ persisted }) => { if (persisted) void judge() })
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "hidden") {
      const since = left = now()
      visit++
      void wait(away).then(() => { if (left === since) hide() })
      return
    }
    const long = left && now() - left >= away
    left = 0
    if (long || veiled) void judge()
  })
}
