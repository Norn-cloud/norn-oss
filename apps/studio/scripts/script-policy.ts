import { createHash } from "node:crypto"
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { designTokens, firstPaint } from "./first-paint.ts"

const policyFile = "script-policy.json"
const digest = /^sha256-[A-Za-z0-9+/]{43}=$/

export function inlineScripts(html: string) {
  return [...html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)]
    .filter(([,attributes,body]) => !/(?:^|\s)src\s*=/i.test(attributes!) && body!.length > 0)
    .map(([,,body]) => "sha256-" + createHash("sha256").update(body!).digest("base64"))
}

function admitScripts(value: unknown) {
  if (!Array.isArray(value) || value.length > 8 || value.some(item => typeof item !== "string" || !digest.test(item)))
    throw Error("Invalid script policy")
  return value as string[]
}

export function scriptSources(hashes: string[]) {
  return ["'self'","'wasm-unsafe-eval'",...hashes.map(hash => "'" + hash + "'")].join(" ")
}

export function signedInManifest(html: string) {
  const plain = '<link rel="manifest" href="./manifest.json">'
  const parts = html.split(plain)
  if (parts.length !== 2) throw Error("Expected one app manifest link")
  return parts.join('<link rel="manifest" href="./manifest.json" crossorigin="use-credentials">')
}

export function builtScripts(dist: string) {
  const path = join(dist,policyFile)
  try { return existsSync(path) ? admitScripts(JSON.parse(readFileSync(path,"utf8"))) : [] }
  catch { return [] }
}

if (import.meta.main) {
  const dist = process.argv[2]
  if (!dist) throw Error("Pass the built client directory")
  const files = readdirSync(dist), sheets = files.filter(name => /^style-.*\.css$/.test(name))
  if (sheets.length !== 1) throw Error("Expected one built stylesheet")
  const sheet = { name: sheets[0]!, text: readFileSync(join(dist,sheets[0]!),"utf8") }
  for (const name of ["index.html","shell.html"]) {
    const page = join(dist,name)
    writeFileSync(page,firstPaint(signedInManifest(readFileSync(page,"utf8")),sheet,designTokens(),files,process.argv[3] === "sample"))
  }
  const hashes = admitScripts(inlineScripts(readFileSync(join(dist,"index.html"),"utf8")))
  writeFileSync(join(dist,policyFile),JSON.stringify(hashes) + "\n")
}
