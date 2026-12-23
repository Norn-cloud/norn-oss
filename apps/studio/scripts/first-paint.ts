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

function skeleton(token: (name: string) => string) {
  const line = (width: string, kind = "") => `<b${kind && ` class="${kind}"`} style="width:${width}"></b>`
  const style = `#first-paint{position:fixed;inset:0;display:flex;background:${token("space.operations")}}` +
    `body:has(>#exact-root>*)>#first-paint{display:none}` +
    `#first-paint>i{flex:none;width:${token("rail.wide")}}#first-paint[data-slim]>i{width:${token("rail.slim")}}` +
    `#first-paint>div{flex:1;min-width:0;margin:8px 0;margin-inline-end:8px;overflow:hidden;box-sizing:border-box;background:${token("surface.island")};border:1px solid ${token("line.border")};border-radius:${token("radius.island")}}` +
    `#first-paint section{max-width:70rem;margin-inline:auto;box-sizing:border-box;padding:34px 48px}` +
    `#first-paint p{display:flex;align-items:center;gap:10px;margin:0;padding:7px 0;border-bottom:1px solid ${token("line.well")}}` +
    `#first-paint p:first-child{padding:0 0 20px;border:0}#first-paint span{flex:1;min-width:0;display:flex;flex-direction:column}#first-paint p:first-child span{gap:6px}` +
    `#first-paint b{display:block;font-size:.8125rem;height:.72em;margin:.365em 0;border-radius:${token("radius.row")};background:${token("viz.track")}}#first-paint .meta{font-size:.75rem;margin:.34em 0}#first-paint .stat{font-size:1.0625rem;margin:.24em 0}` +
    `@media (max-width:1019px){#first-paint section{padding:24px 24px 28px}}` +
    `@media (max-width:819px){#first-paint>i{display:none}#first-paint>div{margin:0;border:0;border-radius:0}#first-paint section{padding:12px 16px 32px}}`
  const tints = Object.fromEntries(Object.entries(accents).map(([accent, name]) => [accent, token(name)]))
  const adapt = `{let f=document.getElementById("first-paint"),k=document.querySelector("[name=exact-state]").content,r=n=>{try{return JSON.parse(localStorage[k+n])}catch{}},` +
    `t=${JSON.stringify(tints)},a=r("accent");if(/^ar\\b/i.test(r("#locale")||navigator.language))f.dir="rtl";if(r("railCollapsed")===true)f.dataset.slim="";` +
    `f.style.background=Object.hasOwn(t,a)?t[a]:/^\\/studio(\\/|$)/.test(location.pathname)?t.iris:t.sky}`
  return `<style data-first-paint>${style}</style>\n<div id="first-paint" aria-hidden="true"><i></i><div><section><p><span>${line("34%", "stat")}${line("22%", "meta")}</span></p>` +
    rows.map(([title, note]) => `<p><span>${line(title)}${line(note, "meta")}</span>${line("12%")}</p>`).join("") +
    `</section></div></div>\n<script>${adapt}</script>\n`
}

export function firstPaint(html: string, forma: string) {
  const end = html.lastIndexOf("</style>\n") + "</style>\n".length, script = html.indexOf('<script src="./assets/webmcp-polyfill.js">')
  if (end < "</style>\n".length || script < end || html.split('<div id="exact-root"></div>').length !== 2) throw Error("Expected the built styles before the scripts and one app root")
  return html.slice(0, end) + skeleton(formaTokens(forma)) + html.slice(end)
}

export const designTokens = () => readFileSync(new URL("../exact/app.forma", import.meta.url), "utf8")
