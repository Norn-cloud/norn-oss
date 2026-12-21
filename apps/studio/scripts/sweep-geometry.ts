import { deepStrictEqual } from "node:assert"
import { readdirSync, readFileSync } from "node:fs"
import { join } from "node:path"
import type { Page } from "playwright-core"

type Sources = Record<string, string | null>
type Finding = {kind:string, source:string, detail:string}

export async function installGeometrySources(page:Page, directory = join(import.meta.dir, "../exact")) {
  const sources: Sources = Object.create(null)
  for (const file of readdirSync(directory).filter(name => name.endsWith(".contract") && !name.endsWith(".test.contract"))) {
    let component = ""
    for (const line of readFileSync(join(directory,file),"utf8").split("\n")) {
      if (/^\S/.test(line)) component = /^component\s+(\w+)/.exec(line)?.[1] ?? ""
      const id = /\btestId="([^"]+)"/.exec(line)?.[1]
      if (!id || !component) continue
      const location = file + ":" + component
      sources[id] = id in sources && sources[id] !== location ? null : location
    }
  }
  await page.addInitScript(map => {
    Object.defineProperty(window,"studioGeometrySources",{value:map})
  }, sources)
}

export function detectGeometry(): Finding[] {
  const findings: Finding[] = []
  const sources = (window as Window & {studioGeometrySources?:Sources}).studioGeometrySources
  const root = document.documentElement
  const tolerance = 2
  const control = "button,input,textarea,select,a[href],[role=button],[role=tab],[role=checkbox],[data-exact-on~=press]"
  const styles = new Map<Element,CSSStyleDeclaration>()
  function style(el:Element) {
    const cached = styles.get(el) ?? getComputedStyle(el)
    styles.set(el,cached)
    return cached
  }
  function label(el:Element) {
    return el.getAttribute("data-testid") || el.id || (el.hasAttribute("data-site") ? "site-" + el.getAttribute("data-site") : el.localName)
  }
  function report(el:Element, kind:string, detail:string) {
    const target = el.closest("[data-testid]") ?? el
    let source = label(target)
    for (let node:Element|null = target; node && sources; node = node.parentElement) {
      const id = node.getAttribute("data-testid")
      if (id && Object.hasOwn(sources,id) && sources[id]) {
        source = sources[id]
        break
      }
    }
    findings.push({kind,source,detail:label(target) + " " + detail})
  }
  if (root.scrollWidth > root.clientWidth + tolerance)
    report(root,"horizontal-scroll",root.scrollWidth + "px exceeds " + root.clientWidth + "px")

  function inspect(el:Element, rect:DOMRect, text:boolean) {
    let x = true, y = true
    let fixed = style(el).position === "fixed"
    const subject = text ? "text" : el.matches(control) ? "control" : "element"
    const size = subject + " at " + [rect.left,rect.top,rect.width,rect.height].map(Math.round).join(",")
    let owner = text ? el : el.parentElement
    while (owner && owner !== root && (x || y)) {
      if (fixed && owner !== el) break
      const css = style(owner)
      fixed = css.position === "fixed"
      if (css.display !== "contents" && css.display !== "inline") {
        const box = owner.getBoundingClientRect()
        const left = box.left + owner.clientLeft, top = box.top + owner.clientTop
        const wider = x && (rect.left < left - tolerance || rect.right > left + owner.clientWidth + tolerance)
        const taller = y && (rect.top < top - tolerance || rect.bottom > top + owner.clientHeight + tolerance)
        const clipsX = ["hidden","clip"].includes(css.overflowX)
        const clipsY = ["hidden","clip"].includes(css.overflowY)
        if (wider && clipsX && text) {
          if (css.textOverflow !== "ellipsis" && !el.closest('[title]:not([title=""])'))
            return report(el,"truncated-text",size + " in " + label(owner))
          x = false
        } else if (wider && clipsX) {
          return report(el,"clipped-" + subject,size + " in " + label(owner))
        }
        if (taller && clipsY)
          return report(el,"clipped-" + subject,size + " in " + label(owner))
        if (css.overflowX !== "visible") x = false
        if (css.overflowY !== "visible") y = false
        if (owner === (text ? el : el.parentElement) && (subject === "control" || text) &&
            ((x && wider) || (y && taller && owner.scrollHeight > owner.clientHeight + tolerance)) &&
            (text || (!fixed && style(el).position !== "absolute" && owner !== document.body)))
          return report(el,"overflowing-" + subject,size + " in " + label(owner))
      }
      owner = owner.parentElement
    }
    const top = rect.top + (fixed ? 0 : window.scrollY)
    if ((x && (rect.left < -tolerance || rect.right > root.clientWidth + tolerance)) ||
        (y && (top < -tolerance || ((fixed || ["hidden","clip"].includes(style(root).overflowY)) &&
          rect.bottom > root.clientHeight + tolerance))))
      report(el,"outside-viewport",size)
  }

  const range = document.createRange()
  for (const el of document.body.querySelectorAll("*")) {
    if (!(el instanceof HTMLElement) || el.closest("select option,[data-exact-offpage],[data-exiting]") ||
        !el.checkVisibility({opacityProperty:true,visibilityProperty:true})) continue
    const box = el.getBoundingClientRect()
    if (box.width <= 1 || box.height <= 1) continue
    const start = findings.length
    const content = el.matches(control + ",img,canvas,video,[data-testid],[data-exact-text]")
    const css = style(el)
    const painted = el.childNodes.length || css.backgroundColor !== "rgba(0, 0, 0, 0)" ||
      css.backgroundImage !== "none" || el.clientLeft || el.clientTop || css.boxShadow !== "none"
    if (content || (painted && (box.left < 0 || box.right > root.clientWidth ||
        box.top + window.scrollY < 0 || css.position === "fixed")))
      inspect(el,box,false)
    if (findings.length !== start || el.matches("textarea,select")) continue
    for (const child of el.childNodes) {
      if (child.nodeType !== Node.TEXT_NODE || !child.textContent?.trim()) continue
      range.selectNodeContents(child)
      inspect(el,range.getBoundingClientRect(),true)
      if (findings.length !== start) break
    }
  }
  return findings
}

export async function testGeometry(page:Page) {
  const cases = [
    ["horizontal-scroll",'<div style="width:120vw;height:20px">Wide</div>'],
    ["outside-viewport",'<button style="position:fixed;top:110vh">Save</button>'],
    ["outside-viewport",'<div style="position:absolute;left:-120px">Lost</div>'],
    ["clipped-control",'<div style="overflow:hidden;width:40px"><input style="width:100px"></div>'],
    ["clipped-element",'<div style="overflow:clip;height:10px"><canvas height="60"></canvas></div>'],
    ["clipped-text",'<div style="height:6px;overflow:hidden">Account</div>'],
    ["truncated-text",'<div style="width:20px;overflow:hidden">Account</div>'],
    ["overflowing-text",'<div style="position:relative;width:20px">Account</div>'],
    ["overflowing-control",'<div style="width:20px"><button>Account</button></div>'],
  ] as const
  const render = async (html:string) => {
    await page.setContent('<!doctype html><style>body{margin:0;font:16px/24px monospace}</style>' + html)
    return page.evaluate(detectGeometry)
  }
  for (const [kind,html] of cases) {
    const found = await render(html)
    if (!found.some(item => item.kind === kind)) throw Error(kind + " missing for " + html + JSON.stringify(found))
  }
  deepStrictEqual(await render(`
    <div style="width:20px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">Account</div>
    <div style="width:20px;overflow:hidden" title="Account">Account</div>
    <div style="width:50px;height:40px;overflow:auto"><div style="width:200vw;height:200vh"><button>Account</button></div></div>
    <div style="display:none;width:200vw">Hidden</div>
    <div style="width:0;height:0;overflow:hidden"><div style="width:10000em;height:1em"></div></div>
    <div style="height:110vh"></div><button>Below fold</button>
  `), [])
}
