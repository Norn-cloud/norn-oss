import { createHash } from "node:crypto"
import { createReadStream, lstatSync, readFileSync, readdirSync, openSync, readSync, closeSync } from "node:fs"
import { join } from "node:path"
import * as Schema from "effect/Schema"
import { decodeStrict, type Mutable } from "../exact/studio-schema.ts"
import { checkPackProject, packIds } from "./work-sources.ts"

export async function fileHash(path: string) {
  const digest = createHash("sha256")
  for await (const chunk of createReadStream(path)) digest.update(chunk)
  return digest.digest("hex")
}

export function assertPackageFile(root:string,path:string) {
  if (path.split("/").some(part=>!part || part==="." || part===".." || part.includes("\\")))
    throw Error("Expected a file inside the Work release")
  const stat=lstatSync(join(root,path))
  if (!stat.isFile() || stat.isSymbolicLink()) throw Error("Release files must be regular files")
  const extension=path.toLowerCase().split(".").pop() ?? ""
  if (["sh","bash","zsh","ksh","fish","command","cmd","bat","ps1","psm1"].includes(extension) ||
      (path!=="bin/norn" && (stat.mode & 0o111)!==0)) throw Error("Standalone launch scripts are not part of a Work release")
  if (path === "bin/norn" && (stat.mode & 0o111) === 0) throw Error("The pinned Norn binary must be executable")
  const descriptor=openSync(join(root,path),"r")
  try {
    const prefix=Buffer.alloc(2)
    if (readSync(descriptor,prefix,0,2,0)===2 && prefix.toString("ascii")==="#!")
      throw Error("Release files cannot have an interpreter launcher header")
  } finally { closeSync(descriptor) }
}

function allowedReleasePath(path:string) {
  return ["norn.json","work.js","README.md","WORK-HOST.md","LICENSE","NOTICE","bin/norn","web/index.html","web/routes.json",
    "definitions/studio-ui/norn.json"].includes(path) ||
    /^web\/(?:assets\/)?[a-zA-Z0-9._/-]+\.(?:js|mjs|css|json|html|map|svg|png|jpg|jpeg|webp|woff2?|ttf|ico|txt|plan|wasm)$/.test(path) ||
    /^definitions\/studio-ui\/exact\/[a-zA-Z0-9._-]+\.norn\.ts$/.test(path) ||
    /^packs\/[a-zA-Z0-9-]+\/(?:norn\.json|studio\.json|(?:src|exact|scenarios)\/[a-zA-Z0-9._-]+\.(?:norn\.ts|screen\.ts|json))$/.test(path) ||
    /^licenses\/[a-zA-Z0-9._-]+$/.test(path) || /^examples\/[a-zA-Z0-9._-]+\.csv$/.test(path)
}

export function isBareServiceOrigin(value: unknown): value is string {
  if (typeof value !== "string") return false
  try {
    const url = new URL(value)
    return url.protocol === "https:" && url.origin === value && !url.username && !url.password
  } catch { return false }
}

const Digest = Schema.String.check(Schema.isPattern(/^[a-f0-9]{64}$/))
const Receipt = Schema.String.check(Schema.isPattern(/^sha256:[a-f0-9]{64}$/))
const PageRelease = Schema.Struct({
  id:Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9-]{0,63}$/)),
  definition:Digest,
  content:Digest,
  receipt:Receipt,
  widgetReceipt:Schema.optionalKey(Receipt),
})
export type PageRelease = Mutable<typeof PageRelease.Type>

type AdmittedPage = {
  projection: { definition: string; widgets?: readonly unknown[] | undefined }
  receipt: string
  widgetReceipt?: string | undefined
}

export function pageRelease(id: string, admitted: AdmittedPage, content: string): PageRelease {
  const hasWidgets = Boolean(admitted.projection.widgets?.length)
  if (hasWidgets && !admitted.widgetReceipt)
    throw Error("Missing widget receipt for packaged page " + id)
  if (!hasWidgets && admitted.widgetReceipt !== undefined)
    throw Error("Unexpected widget receipt for packaged page " + id)
  try {
    return decodeStrict(PageRelease, {
      id,
      definition: admitted.projection.definition,
      content,
      receipt: admitted.receipt,
      ...(admitted.widgetReceipt !== undefined ? { widgetReceipt: admitted.widgetReceipt } : {}),
    })
  } catch {
    throw Error("Invalid packaged page release metadata " + id)
  }
}

export function matchesPageRelease(expected:PageRelease,current:PageRelease) {
  return expected.id===current.id && expected.definition===current.definition && expected.content===current.content &&
    (expected.widgetReceipt!==undefined)===(current.widgetReceipt!==undefined)
}

const ReleasePath = Schema.String.check(Schema.isMaxLength(512))
const Hashes = Schema.Record(ReleasePath,Digest).check(
  Schema.makeFilter<Record<string,string>>(value=>Object.keys(value).length <= 512))
const CommonRelease = {
  version:Schema.Literal(1),
  platform:Schema.String.check(Schema.isPattern(/^[a-z0-9_-]{1,32}$/)),
  arch:Schema.String.check(Schema.isPattern(/^[a-z0-9_-]{1,32}$/)),
  interface:Digest,
  pages:Schema.Array(PageRelease).check(Schema.isMaxLength(64)),
  hashes:Hashes,
}
const WebRelease = Schema.Struct(CommonRelease)
const ServiceRelease = Schema.Struct({
  ...CommonRelease,
  mode:Schema.Literal("service"),
  origin:Schema.String.check(Schema.isMaxLength(2048),Schema.makeFilter<string>(isBareServiceOrigin)),
  nativeCli:Schema.Struct({path:Schema.Literal("bin/norn"),sha256:Digest}),
})
const Release = Schema.Union([ServiceRelease,WebRelease])
type Release = Mutable<typeof Release.Type>

export async function checkFiles(root: string) {
  const manifest = join(root, "release.json")
  if (!lstatSync(root).isDirectory() || !lstatSync(manifest).isFile() || lstatSync(manifest).size > 1048576)
    throw Error("Expected the Work package and its release manifest")
  assertPackageFile(root,"release.json")
  let release: Release
  try { release = decodeStrict(Release,JSON.parse(readFileSync(manifest,"utf8"))) }
  catch { throw Error("Invalid Work release manifest") }
  const mode = "mode" in release ? "service" : "web"
  const hashes = release.hashes
  if (release.platform !== process.platform || release.arch !== process.arch)
    throw Error("Use a Work package built for " + process.platform + " " + process.arch)
  const required = ["norn.json","bin/norn","work.js","definitions/studio-ui/norn.json",...(mode==="web"?["web/index.html","web/routes.json"]:[])]
  if (!required.every(key => Object.hasOwn(hashes,key)))
    throw Error("Incomplete Work release manifest")
  const unexpected = Object.keys(hashes).find(path=>!allowedReleasePath(path))
  if (unexpected) throw Error("Unexpected package path " + unexpected)
  if (new Set(release.pages.map(page => page.id)).size !== release.pages.length)
    throw Error("Duplicate Work page release metadata")
  if ("mode" in release) {
    if (release.nativeCli.sha256 !== hashes["bin/norn"] ||
        ["README.md","WORK-HOST.md","LICENSE","NOTICE","licenses/effect-LICENSE","licenses/typescript-LICENSE.txt",
          "licenses/typescript-ThirdPartyNoticeText.txt"].some(path => !Object.hasOwn(hashes,path)) ||
        Object.keys(hashes).some(path => path.startsWith("web/") || path.startsWith("examples/") || path.startsWith("licenses/exact-")))
      throw Error("Invalid API service release metadata")
  }
  const missing = new Set(Object.keys(hashes))
  async function inspect(prefix: string) {
    for (const entry of readdirSync(join(root,prefix), { withFileTypes:true })) {
      const file = prefix + entry.name
      if (file === "release.json") continue
      if (entry.isDirectory()) {
        if (!Object.keys(hashes).some(key => key.startsWith(file + "/"))) throw Error("Unexpected package directory " + file)
        await inspect(file + "/")
      } else {
        if (!allowedReleasePath(file)) throw Error("Unexpected package path " + file)
        try { assertPackageFile(root,file) }
        catch { throw Error("Unexpected or executable package file " + file) }
        if (!missing.delete(file)) throw Error("Unexpected or executable package file " + file)
        if (await fileHash(join(root,file)) !== hashes[file]) throw Error("Package file changed. Restore " + file)
      }
    }
  }
  await inspect("")
  if (missing.size) throw Error("Missing package file " + missing.values().next().value)
  const ids=packIds(join(root,"definitions"))
  for (const id of ids) checkPackProject(join(root,"definitions"),id)
  if (!ids.length) throw Error("The Work package must declare at least one typed app pack")
  const packageIds=readdirSync(join(root,"packs"),{withFileTypes:true}).filter(entry=>entry.isDirectory()).map(entry=>entry.name).sort()
  if (packageIds.join("\n")!==[...ids].sort().join("\n")) throw Error("The package must contain exactly the declared app packs")
  let origin: string | null = null
  if ("mode" in release) origin = release.origin
  else {
    const rawRoutes: unknown = JSON.parse(readFileSync(join(root,"web/routes.json"),"utf8"))
    const routes = Schema.decodeUnknownSync(Schema.Struct({
      base:Schema.optional(Schema.Literal("/work/")), origin:Schema.optional(Schema.String)
    }))(rawRoutes)
    origin = routes.origin ?? null
    if (Boolean(routes.base) !== (origin !== null) || (origin !== null && !isBareServiceOrigin(origin)))
      throw Error("Expected a loopback sample or the Studio HTTPS mount")
  }
  return { mode, origin, files: Object.keys(hashes).length, platform: release.platform, arch: release.arch,
    interface: release.interface, pages: release.pages }
}
