type Sheet = { replaceSync(text: string): void }
type Page = {
  document?: { documentElement: { toggleAttribute(name: string, force: boolean): boolean }; adoptedStyleSheets: Sheet[] }
  CSSStyleSheet?: new () => Sheet
  addEventListener?: (name: string, act: (event: { persisted?: boolean }) => void) => void
  location?: { reload(): void }
}

const veil = "data-norn-away"
const patience = 5_000

export function guardReturn(same: () => Promise<boolean>, page = globalThis as unknown as Page) {
  const { document, CSSStyleSheet: Styles, location } = page
  if (!document || !Styles || !location || !page.addEventListener) return
  const sheet = new Styles()
  sheet.replaceSync(`:root[${veil}], :root[${veil}] *, :root[${veil}] *::backdrop { visibility: hidden !important }`)
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet]
  const hide = (away: boolean) => document.documentElement.toggleAttribute(veil, away)
  page.addEventListener("pagehide", ({ persisted }) => { if (persisted) hide(true) })
  page.addEventListener("pageshow", ({ persisted }) => {
    if (!persisted) return
    hide(true)
    const late = new Promise<boolean>(resolve => setTimeout(() => resolve(false), patience))
    void Promise.race([same().catch(() => false), late]).then(kept => kept ? hide(false) : location.reload())
  })
}
