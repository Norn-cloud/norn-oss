import { createHash } from "node:crypto"
import { createReadStream, lstatSync, readFileSync, readdirSync, openSync, readSync, closeSync } from "node:fs"
import { join } from "node:path"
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

export async function checkFiles(root: string) {
  const manifest = join(root, "release.json")
  if (!lstatSync(root).isDirectory() || !lstatSync(manifest).isFile() || lstatSync(manifest).size > 1048576)
    throw Error("Expected the Work package and its release manifest")
  assertPackageFile(root,"release.json")
  const release = JSON.parse(readFileSync(manifest, "utf8"))
  if (release.version !== 1 || release.platform !== process.platform || release.arch !== process.arch)
    throw Error("Use a Work package built for " + process.platform + " " + process.arch)
  const hashes: Record<string,string> = release.hashes
  if (!hashes || typeof hashes !== "object" || Array.isArray(hashes) || !Array.isArray(release.pages) ||
      !["norn.json","bin/norn","work.js","web/index.html","web/routes.json","definitions/studio-ui/norn.json"].every(key => Object.hasOwn(hashes,key)))
    throw Error("Incomplete Work release manifest")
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
  const { base, origin } = JSON.parse(readFileSync(join(root,"web/routes.json"),"utf8"))
  if ((base && base !== "/work/") || Boolean(base) !== Boolean(origin) ||
      (origin && (typeof origin !== "string" || new URL(origin).origin !== origin || new URL(origin).protocol !== "https:")))
    throw Error("Expected a loopback sample or the Studio HTTPS mount")
  return { origin: (origin || null) as string | null, files: Object.keys(hashes).length, platform: release.platform, arch: release.arch,
    interface: release.interface as string, pages: release.pages as { id:string; definition:string; content:string; receipt:string }[] }
}
