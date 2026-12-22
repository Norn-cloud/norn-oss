import { copyFileSync, existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs"
import { join, resolve } from "node:path"

const bootstrap = { script: { src: "./assets/webmcp-polyfill.js" } }
const typeface = { link: { rel: "stylesheet", href: "./assets/type.css" } }

export function configureWebMCP(appDir: string, tools: Record<string,unknown>) {
  const polyfillPath = resolve(import.meta.dir, "../node_modules/@w3c/webmcp-polyfill/dist/polyfill.js")
  const manifestPath = join(appDir, "app.json")
  const manifest = JSON.parse(readFileSync(manifestPath, "utf8"))
  manifest.intents = {...manifest.intents,tools}
  const head = manifest.host?.web?.head ?? []
  if (!Array.isArray(head)) throw Error("host.web.head must be an array")
  const owned = [bootstrap, typeface].map(entry => JSON.stringify(entry))
  const retained = head.filter((entry: unknown) => !owned.includes(JSON.stringify(entry)))
  manifest.host ??= {}
  manifest.host.web ??= {}
  manifest.host.web.head = [bootstrap, typeface, ...retained]

  const assets = join(appDir, "assets")
  mkdirSync(assets, { recursive: true })
  writeFileSync(join(assets, "type.css"), "html{text-rendering:geometricPrecision}\n")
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
