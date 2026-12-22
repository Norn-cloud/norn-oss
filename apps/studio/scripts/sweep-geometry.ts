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
      const id = /\b(?:testId|tid)="([^"]+)"/.exec(line)?.[1]
      if (!id || !component) continue
      const location = file + ":" + component
      sources[id] = id in sources && sources[id] !== location ? null : location
    }
  }
  await page.addInitScript(map => {
    Object.defineProperty(window,"studioGeometrySources",{value:map})
  }, sources)
}

export function detectGeometry() {
  const findings: Finding[] = []
  const chrome = {latin:0,bound:0,unmarked:0}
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
          if (!el.closest('[title]:not([title=""])'))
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
  const shown = (el:Element) => el.checkVisibility({opacityProperty:true,visibilityProperty:true})
  const overlaps = (a:DOMRect,b:DOMRect) => Math.min(a.bottom,b.bottom) > Math.max(a.top,b.top)
  const rail = 'nav,[role=navigation],[role=toolbar],[data-exact-sidebar],[data-exact-bar],[data-testid^="rail-"],[data-testid*="toolbar"]'
  const heading = "h1,h2,h3,h4,h5,h6,[role=heading]"
  const chromeSelector = [rail,heading,control,'label,header,footer,legend,summary,[role=banner],[role=menu],[role=menuitem],[role=tablist],[role=status],[data-chrome]'].join(",")
  const data = '[data-user-data],[data-user],[data-identifier],[data-id-value],[data-fixture="data"],[data-content="user"],[translate=no],code,pre,kbd,samp,[contenteditable=true]'
  const arabic = /^ar(?:-|$)/i.test(navigator.language) || /^ar(?:-|$)/i.test(root.lang)
  const titles = new Map<string,Element>()
  const normalized = (s:string) => s.trim().replace(/\s+/g," ").toLowerCase()
  function visibleRect(el:Element,box:DOMRect) {
    let l=Math.max(0,box.left), t=Math.max(0,box.top)
    let r=Math.min(root.clientWidth,box.right), b=Math.min(root.clientHeight,box.bottom)
    for (let p=el.parentElement; p && p!==root && l<r && t<b; p=p.parentElement) {
      const css = style(p)
      if (css.display === "contents" || css.overflow === "visible") continue
      const bounds = p.getBoundingClientRect()
      if (css.overflowX !== "visible") { l=Math.max(l,bounds.left); r=Math.min(r,bounds.right) }
      if (css.overflowY !== "visible") { t=Math.max(t,bounds.top); b=Math.min(b,bounds.bottom) }
    }
    return l<r && t<b
  }
  function checkTitle(el:HTMLElement,box:DOMRect) {
    const title = normalized(el.innerText)
    if (!title || !visibleRect(el,box)) return
    const first = titles.get(title)
    if (!first) titles.set(title,el)
    else if (!first.contains(el) && !el.contains(first) && (first.matches(heading) || el.matches(heading)))
      report(el,"duplicate-title","Repeats "+label(first)+" · "+title.slice(0,80))
  }
  function checkControl(el:HTMLElement) {
    const named = [el.getAttribute("aria-label"),el.title,el.innerText,
      ...((el.getAttribute("aria-labelledby") ?? "").split(/\s+/).map(id => document.getElementById(id)?.textContent))]
    if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement || el instanceof HTMLSelectElement)
      named.push(...Array.from(el.labels ?? [],item => item.innerText))
    if (el instanceof HTMLInputElement && /^(submit|button|reset)$/.test(el.type)) named.push(el.value)
    if (named.some(text => text?.trim())) return
    for (const icon of el.querySelectorAll("img,svg,[data-icon],[data-symbol-source],[role=img]")) {
      const box = icon.getBoundingClientRect()
      if (shown(icon) && box.width && box.height && (!(icon instanceof HTMLImageElement) || icon.naturalWidth)) return
    }
    if (style(el).backgroundImage === "none" && style(el).maskImage === "none")
      report(el,"unnamed-control",el.localName+" has no icon or accessible name")
  }
  function textBox(node:Text) {
    range.selectNodeContents(node)
    if (style(node.parentElement!).whiteSpace !== "pre-wrap") return range.getBoundingClientRect()
    const words = [...node.data.matchAll(/\S+/g)].map(({index,0:word}) => {
      range.setStart(node,index)
      range.setEnd(node,index+word.length)
      return range.getBoundingClientRect()
    })
    const x = Math.min(...words.map(box => box.left)), y = Math.min(...words.map(box => box.top))
    return new DOMRect(x,y,Math.max(...words.map(box => box.right))-x,Math.max(...words.map(box => box.bottom))-y)
  }
  function checkWords(el:HTMLElement,node:Text) {
    const text = node.data
    range.selectNodeContents(node)
    if (!visibleRect(el,range.getBoundingClientRect())) return
    if (arabic && el.closest(chromeSelector) && !el.closest(data) && /^[\p{Script=Latin}]+(?:\s+[\p{Script=Latin}]+)*$/u.test(text.trim())) {
      chrome.latin++
      const bound = el.closest("[data-sweep-text]")
      const marker = bound?.getAttribute("data-sweep-text")
      const words = " "+text.trim().replace(/\s+/g," ")+" "
      const fragments = bound?.getAttribute("data-sweep-literals")?.split("|") ?? []
      const [kind,file,component,line] = marker?.split(":") ?? []
      if (!kind) chrome.unmarked++
      if (kind === "mixed" && fragments.some(part => words.includes(" "+part+" ")))
        findings.push({kind:"untranslated-literal",source:file+":"+component,
          detail:"line "+line+" · "+text.trim().slice(0,80)})
      else if (kind === "data" || kind === "identifier" || kind === "mixed") chrome.bound++
      else if (file && component) findings.push({kind:"untranslated-chrome",source:file+":"+component,
        detail:kind+" line "+line+" · "+text.trim().slice(0,80)})
      else report(el,"untranslated-chrome",text.trim().slice(0,80))
    }
    const scale = el.offsetWidth ? el.getBoundingClientRect().width/el.offsetWidth : 1
    const font = parseFloat(style(el).fontSize)*scale
    for (const match of text.matchAll(/(?<=[\p{L}\p{N}]) (?=[\p{L}\p{N}])/gu)) {
      const i = match.index
      range.setStart(node,i)
      range.setEnd(node,i+1)
      const space = range.getBoundingClientRect()
      if (space.width >= font/8) continue
      range.setStart(node,i-1)
      range.setEnd(node,i)
      const left = range.getBoundingClientRect()
      range.setStart(node,i+1)
      range.setEnd(node,i+2)
      const right = range.getBoundingClientRect()
      if (overlaps(left,right) && visibleRect(el,left) && visibleRect(el,right))
        report(el,"collapsed-space",label(el)+" space at "+i+" advances "+space.width.toFixed(2)+"px at "+font+"px · "+text.slice(Math.max(0,i-24),i+25))
    }
  }
  function checkScroll(el:HTMLElement,box:DOMRect,css:CSSStyleDeclaration) {
    if (!["auto","scroll"].includes(css.overflowX) || el.scrollWidth <= el.clientWidth + tolerance) return
    const left = box.left + el.clientLeft, right = left + el.clientWidth
    const bar = el.offsetHeight - el.clientHeight - el.clientTop - parseFloat(css.borderBottomWidth)
    if (bar > tolerance && css.scrollbarWidth !== "none") return
    const indicators = el.parentElement?.querySelectorAll('[role=scrollbar],[data-scroll-indicator],[aria-label^="Next "],[aria-label^="Previous "]') ?? []
    for (const indicator of indicators) {
      if (shown(indicator) && (el.contains(indicator) || (el.id && indicator.getAttribute("aria-controls") === el.id))) return
    }
    for (const item of el.querySelectorAll(":scope > *,button,[role=listitem],li,[data-testid]")) {
      if (!shown(item)) continue
      const r = item.getBoundingClientRect()
      if (!overlaps(box,r) || r.width > el.clientWidth) continue
      const amount = Math.min(right,r.right) - Math.max(left,r.left)
      if (amount >= 8 && r.width - amount >= 8) return
    }
    report(el,"hidden-by-scroll",el.scrollWidth+"px in "+el.clientWidth+"px without a visible next item or indicator")
  }
  function checkIcon(el:Element,box:DOMRect) {
    const row = el.parentElement
    if (!row || ["absolute","fixed"].includes(style(el).position) ||
        !style(row).flexDirection.startsWith("row")) return
    const walker = document.createTreeWalker(row,NodeFilter.SHOW_TEXT)
    let line = 0
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (!node.textContent?.trim() || el.contains(node) || !shown(node.parentElement!)) continue
      range.selectNodeContents(node)
      if (!overlaps(box,range.getBoundingClientRect())) continue
      const css = style(node.parentElement!)
      line = Math.max(line,parseFloat(css.lineHeight) || parseFloat(css.fontSize)*1.2)
    }
    const size = Math.max(box.width,box.height)
    if (line && size > 1.5*line) report(el,"icon-scale",Math.round(size)+"px icon beside "+Math.round(line)+"px line")
  }
  function checkHeader(title:Element) {
    const group = title.parentElement
    const row = group?.parentElement
    if (!group || !row || !style(row).flexDirection.startsWith("row")) return
    const actions = [...row.querySelectorAll(control)].filter(el => !group.contains(el) && shown(el))
    if (!actions.some(el => overlaps(el.getBoundingClientRect(),group.getBoundingClientRect()))) return
    const subtitle = title.nextElementSibling
    if (!subtitle || !shown(subtitle) || !subtitle.textContent?.trim() || subtitle.matches(control)) return
    const text = document.createTreeWalker(subtitle,NodeFilter.SHOW_TEXT)
    for (let node = text.nextNode(); node; node = text.nextNode()) {
      if (!node.textContent?.trim()) continue
      range.selectNodeContents(node)
      const lines = new Set([...range.getClientRects()].filter(r => r.width > 0).map(r => Math.round(r.top)))
      if (lines.size > 1) return report(title,"header-squeeze","Subtitle wraps beside a header action")
    }
  }
  for (const icon of document.querySelectorAll('[data-symbol-source],img[aria-hidden=true],svg[aria-hidden=true],[data-icon]'))
    if (shown(icon)) checkIcon(icon,icon.getBoundingClientRect())
  for (const title of document.querySelectorAll('h1,[role=heading][aria-level="1"]'))
    if (shown(title)) checkHeader(title)
  for (const el of document.body.querySelectorAll("*")) {
    if (!(el instanceof HTMLElement) || el.closest("select option,[data-exact-offpage],[data-exiting]") ||
        !el.checkVisibility({opacityProperty:true,visibilityProperty:true})) continue
    const box = el.getBoundingClientRect()
    if (box.width <= 1 || box.height <= 1) continue
    if (el.matches(heading) || (box.top < 72 && el.matches("header [data-exact-text],[data-exact-text],[data-screen-title]") &&
        !el.closest(control+","+rail+","+heading+","+data))) checkTitle(el,box)
    if (el.matches(control) && el.closest(rail) && visibleRect(el,box)) checkControl(el)
    for (const node of el.childNodes)
      if (node instanceof Text && node.data.trim()) checkWords(el,node)
    const start = findings.length
    const content = el.matches(control + ",img,canvas,video,[data-testid],[data-exact-text]")
    const css = style(el)
    checkScroll(el,box,css)
    const painted = el.childNodes.length || css.backgroundColor !== "rgba(0, 0, 0, 0)" ||
      css.backgroundImage !== "none" || el.clientLeft || el.clientTop || css.boxShadow !== "none"
    if (content || (painted && (box.left < 0 || box.right > root.clientWidth ||
        box.top + window.scrollY < 0 || css.position === "fixed")))
      inspect(el,box,false)
    if (findings.length !== start || el.matches("textarea,select")) continue
    for (const child of el.childNodes) {
      if (child.nodeType !== Node.TEXT_NODE || !child.textContent?.trim()) continue
      inspect(el,textBox(child as Text),true)
      if (findings.length !== start) break
    }
  }
  return {findings,chrome}
}

export async function testGeometry(page:Page) {
  const cases = [
    ["collapsed-space",'<div style="font:20px/32px monospace;word-spacing:-11px">Test app</div>'],
    ["collapsed-space",'<div style="zoom:.4;font:20px/32px monospace;word-spacing:-11px">Test app</div>'],
    ["duplicate-title",'<div data-screen-title>My work</div><div role="heading">My work</div>'],
    ["unnamed-control",'<nav><button style="width:40px;height:40px"></button></nav>'],
    ["untranslated-chrome",'<div role="toolbar"><button data-sweep-text="key:fixture.contract:Menu:12">Review changes</button></div>'],
    ["untranslated-literal",'<button data-sweep-text="mixed:fixture.contract:Menu:14" data-sweep-literals="Open|records">Open Receivables</button>'],
    ["hidden-by-scroll",'<div style="width:60px;display:flex;overflow:auto;scrollbar-width:none"><button style="min-width:60px">One</button><button style="min-width:60px">Two</button></div>'],
    ["icon-scale",'<div style="display:flex"><span>Row</span><span data-icon style="width:40px;height:40px"></span></div>'],
    ["header-squeeze",'<div style="display:flex"><div style="width:70px"><strong role="heading" aria-level="1">Orders</strong><div>Sample data</div></div><button>Review</button></div>'],
    ["horizontal-scroll",'<div style="width:120vw;height:20px">Wide</div>'],
    ["outside-viewport",'<button style="position:fixed;top:110vh">Save</button>'],
    ["outside-viewport",'<div style="position:absolute;left:-120px">Lost</div>'],
    ["clipped-control",'<div style="overflow:hidden;width:40px"><input style="width:100px"></div>'],
    ["clipped-element",'<div style="overflow:clip;height:10px"><canvas height="60"></canvas></div>'],
    ["clipped-text",'<div style="height:6px;overflow:hidden">Account</div>'],
    ["truncated-text",'<div style="width:20px;overflow:hidden">Account</div>'],
    ["truncated-text",'<div style="width:20px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">Account</div>'],
    ["overflowing-text",'<div style="position:relative;width:20px">Account</div>'],
    ["overflowing-text",'<div style="position:relative;width:40px;white-space:pre-wrap">An Account</div>'],
    ["overflowing-control",'<div style="width:20px"><button>Account</button></div>'],
  ] as const
  const render = async (html:string,arabic=false) => {
    await page.setContent('<!doctype html><html '+(arabic ? 'lang="ar" dir="rtl"' : '')+'><style>body{margin:0;font:16px/24px monospace}</style>' + html)
    return (await page.evaluate(detectGeometry)).findings
  }
  for (const [kind,html] of cases) {
    const found = await render(html,kind.startsWith("untranslated-"))
    if (!found.some(item => item.kind === kind)) throw Error(kind + " missing for " + html + JSON.stringify(found))
  }
  deepStrictEqual(await render(`
    <div role="toolbar"><button aria-label="حفظ"></button><button><svg width="12" height="12"><circle r="4"/></svg></button></div>
    <button data-identifier>Order</button><button data-user-data>Example Customer</button><button data-sweep-text="data">Sample name</button><button data-sweep-text="identifier">EN</button><button data-sweep-text="mixed:fixture.contract:Menu:14" data-sweep-literals="Open|s">Openings</button>
    <div style="width:40px">Test app</div><div>Source and key</div>
    <div style="zoom:.4;font:13px sans-serif">Submit for review</div>
    <div style="transform:scale(.4);font:13px sans-serif">Submit for approval</div>
    <div role="heading">العنوان</div><div role="heading" style="margin-top:110vh">العنوان</div>
  `,true), [])
  deepStrictEqual(await render(`
    <div style="width:20px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap" title="Account">Account</div>
    <div style="width:20px;overflow:hidden" title="Account">Account</div>
    <div style="display:flex"><span>Row</span><span data-icon style="width:24px;height:24px"></span></div>
    <div style="width:80px;display:flex;overflow:auto"><button style="min-width:60px">One</button><button style="min-width:60px">Two</button></div>
    <div style="display:flex"><div><strong role="heading" aria-level="1">Orders</strong><div>Sample data</div></div><button>Review</button></div>
    <div style="width:50px;height:40px;overflow:auto"><span data-scroll-indicator>→</span><div style="width:200vw;height:200vh"><button>Account</button></div></div>
    <div style="position:relative;display:flex"><svg aria-hidden="true" style="position:absolute;width:420px;height:80px"></svg><span>Diagram</span></div>
    <div style="display:flex"><div><h1 style="line-height:1.4">Overview</h1><div><div>Owner</div><div>Manager</div></div></div><button>Review</button></div>
    <div style="position:relative;width:86px;white-space:pre-wrap">Accounts Payable</div>
    <div style="display:none;width:200vw">Hidden</div>
    <div style="width:0;height:0;overflow:hidden"><div style="width:10000em;height:1em"></div></div>
    <div style="height:110vh"></div><button>Below fold</button>
  `), [])
}
