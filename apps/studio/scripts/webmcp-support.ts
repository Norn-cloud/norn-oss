import { copyFileSync, existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs"
import { join, resolve } from "node:path"

const bootstrap = { script: { src: "./assets/webmcp-polyfill.js" } }
const typeface = { link: { rel: "stylesheet", href: "./assets/type.css" } }
const early = { script: { src: "./assets/arabic-type.js" } }
const styles = `html{text-rendering:geometricPrecision}
@font-face{font-family:"Cairo";src:url("cairo.woff2") format("woff2");font-weight:200 1000;font-style:normal;font-display:swap;unicode-range:U+0600-06FF,U+0750-077F,U+0870-08FF,U+FB50-FDFF,U+FE70-FEFC}
`
const loader = `try {
  const state = document.querySelector("meta[name=exact-state]")
  const chosen = state && JSON.parse(localStorage.getItem(state.content + "#locale"))
  if (/^ar(?:-|$)/i.test(chosen || navigator.language)) document.fonts.load("1em Cairo", "\\u0627").catch(() => {})
} catch {}
`

export function configureWebMCP(appDir: string, tools: Record<string,unknown>) {
  const polyfillPath = resolve(import.meta.dir, "../node_modules/@w3c/webmcp-polyfill/dist/polyfill.js")
  const manifestPath = join(appDir, "app.json")
  const manifest = JSON.parse(readFileSync(manifestPath, "utf8"))
  manifest.intents = {...manifest.intents,tools}
  const head = manifest.host?.web?.head ?? []
  if (!Array.isArray(head)) throw Error("host.web.head must be an array")
  const owned = [bootstrap, typeface, early].map(entry => JSON.stringify(entry))
  const retained = head.filter((entry: unknown) => !owned.includes(JSON.stringify(entry)))
  manifest.host ??= {}
  manifest.host.web ??= {}
  manifest.host.web.head = [bootstrap, typeface, early, ...retained]

  const assets = join(appDir, "assets")
  mkdirSync(assets, { recursive: true })
  writeFileSync(join(assets, "type.css"), styles)
  writeFileSync(join(assets, "arabic-type.js"), loader)
  const assetPath = join(assets, "webmcp-polyfill.js")
  const license = resolve(import.meta.dir, "../node_modules/@w3c/webmcp-polyfill/LICENSE")
  for (const [source,dest] of [[polyfillPath,assetPath],[license,join(assets,"webmcp-polyfill-LICENSE.txt")]] as const) {
    if (!existsSync(dest) || !readFileSync(dest).equals(readFileSync(source))) copyFileSync(source,dest)
  }
  const nextManifest = JSON.stringify(manifest, null, 2) + "\n"
  if (readFileSync(manifestPath, "utf8") !== nextManifest) {
    writeFileSync(manifestPath + ".tmp", nextManifest)
    renameSync(manifestPath + ".tmp", manifestPath)
  }
}
