import { readFileSync } from "node:fs"

const rows = [["52%","31%"],["44%","26%"],["38%","31%"],["52%","26%"],["44%","31%"],["38%","26%"],["52%","31%"],["44%","26%"]] as const
const accents = { mint: "space.credit", honey: "space.gold", iris: "space.studio", sky: "space.operations" } as const

export function formaTokens(source: string) {
  return (name: string) => {
    const lines = source.split("\n").map(line => line.trim()).filter(line => line.startsWith(name + " =") || line.startsWith(name + ":"))
    const value = lines.length === 1 ? lines[0]!.slice(lines[0]!.indexOf("=") + 1).split(/\s+pair=/)[0]!.trim() : ""
    if (!/^(?:light-dark\([^;{}<]+\)|#[0-9a-f]{3,8}|\d+px)$/.test(value)) throw Error("Unexpected design token " + name)
    return value
  }
}

const pieces = ["canvas-capture", "collection-glue", "fragment", "frame-navigation", "geometry-glue", "input-glue", "list-selection", "list-text",
  "media-glue", "resize-glue", "symbol-roles", "ts-body-from", "ts-sqlite", "ts-stream"]

function pieceLinks(files: readonly string[]) {
  return pieces.map(piece => {
    const found = files.filter(name => name.startsWith(piece + "-") && /^-[A-Za-z0-9_-]{8}\.js$/.test(name.slice(piece.length)))
    if (found.length !== 1) throw Error("Expected one built " + piece + " file")
    return `<link rel="modulepreload" href="./${found[0]}">\n`
  }).join("")
}

const askEarly = `{let w=document.querySelector('link[rel=modulepreload][href*="/runtime-"]'),d,a=()=>{if(d)return;d=1;let l=document.createElement("link");l.rel="preload";l.as="fetch";l.crossOrigin="anonymous";` +
  `l.href="./api/work/start?locale="+(document.getElementById("first-paint").dir=="rtl"?"ar":"en");document.head.append(l)};w.addEventListener("load",a);if(performance.getEntriesByName(w.href).length)a()}`

function skeleton(token: (name: string) => string, asks: boolean) {
  const line = (width: string, height: string) => `<b style="width:${width};height:${height}"></b>`
  const style = `#first-paint{position:fixed;inset:0;display:flex;background:${token("space.operations")}}` +
    `body:has(>#exact-root>*)>#first-paint{display:none}` +
    `#first-paint>i{flex:none;width:${token("rail.wide")}}#first-paint[data-slim]>i{width:${token("rail.slim")}}` +
    `#first-paint>div{flex:1;min-width:0;margin:8px 0;margin-inline-end:8px;overflow:hidden;box-sizing:border-box;background:${token("surface.island")};border:1px solid ${token("line.border")};border-radius:${token("radius.island")}}` +
    `#first-paint section{max-width:70rem;margin-inline:auto;box-sizing:border-box;padding:34px 48px}` +
    `#first-paint p{display:flex;align-items:center;gap:10px;margin:0;padding:12px 0;border-bottom:1px solid ${token("line.well")}}` +
    `#first-paint p:first-child{padding:0 0 20px;border:0}#first-paint span{flex:1;min-width:0}` +
    `#first-paint b{display:block;margin:4px 0;border-radius:${token("radius.row")};background:${token("viz.track")}}` +
    `@media (max-width:1019px){#first-paint section{padding:24px 24px 28px}}` +
    `@media (max-width:819px){#first-paint>i{display:none}#first-paint>div{margin:0;border:0;border-radius:0}#first-paint section{padding:12px 16px 32px}}`
  const tints = Object.fromEntries(Object.entries(accents).map(([accent, name]) => [accent, token(name)]))
  const adapt = `{let f=document.getElementById("first-paint"),k=document.querySelector("[name=exact-state]").content,r=n=>{try{return JSON.parse(localStorage[k+n])}catch{}},` +
    `t=${JSON.stringify(tints)},a=r("accent");if(/^ar\\b/i.test(r("#locale")||navigator.language))f.dir="rtl";if(r("railCollapsed")===true)f.dataset.slim="";` +
    `f.style.background=Object.hasOwn(t,a)?t[a]:/^\\/studio(\\/|$)/.test(location.pathname)?t.iris:t.sky}`
  return `<style data-first-paint>${style}</style>\n<div id="first-paint" aria-hidden="true"><i></i><div><section><p><span>${line("34%", "15px")}${line("22%", "9px")}</span></p>` +
    rows.map(([title, note]) => `<p><span>${line(title, "9px")}${line(note, "9px")}</span>${line("12%", "9px")}</p>`).join("") +
    `</section></div></div>\n<script>${adapt}${asks ? askEarly : ""}</script>\n`
}

function once(html: string, from: string, to: string) {
  const parts = html.split(from)
  if (parts.length !== 2) throw Error("Expected one " + from.slice(0, 60))
  return parts.join(to)
}

export function firstPaint(html: string, sheet: { name: string; text: string }, forma: string, files: readonly string[], asks: boolean) {
  if (!/^style-[A-Za-z0-9_-]{8}\.css$/.test(sheet.name) || !sheet.text) throw Error("Expected the built stylesheet")
  const linked = once(html, `<style>${sheet.text}</style>`, pieceLinks(files) + `<link rel="stylesheet" href="./${sheet.name}">`)
  const deferred = once(linked, `<script src="./assets/webmcp-polyfill.js"></script>`, `<script defer src="./assets/webmcp-polyfill.js"></script>`)
  const typed = once(deferred, `<link rel="stylesheet" href="./assets/type.css">`, `<style>html{text-rendering:geometricPrecision}</style>`)
  return once(typed, `<div id="exact-root"></div>`, skeleton(formaTokens(forma), asks) + `<div id="exact-root"></div>`)
}

export const designTokens = () => readFileSync(new URL("../exact/app.forma", import.meta.url), "utf8")
