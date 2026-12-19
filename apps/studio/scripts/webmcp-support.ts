import { copyFileSync, existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs"
import { join, resolve } from "node:path"

const bootstrap = { script: { src: "./assets/webmcp-polyfill.js" } }

export function configureWebMCP(appDir: string, tools: Record<string,unknown>) {
  const polyfillPath = resolve(import.meta.dir, "../node_modules/@w3c/webmcp-polyfill/dist/polyfill.js")
  const manifestPath = join(appDir, "app.json")
  const manifest = JSON.parse(readFileSync(manifestPath, "utf8"))
  manifest.intents = {...manifest.intents,tools}
  const head = manifest.host?.web?.head ?? []
  if (!Array.isArray(head)) throw Error("host.web.head must be an array")
  const retained = head.filter((entry: unknown) =>
    !(typeof entry === "object" && entry !== null && "script" in entry
      && typeof entry.script === "object" && entry.script !== null
      && "src" in entry.script && entry.script.src === bootstrap.script.src),
  )
  manifest.host ??= {}
  manifest.host.web ??= {}
  manifest.host.web.head = [bootstrap, ...retained]

  const assets = join(appDir, "assets")
  mkdirSync(assets, { recursive: true })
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
