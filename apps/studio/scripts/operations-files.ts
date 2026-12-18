import { createHash } from "node:crypto"
import { createReadStream, lstatSync, readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"

export async function fileHash(path: string) {
  const digest = createHash("sha256")
  for await (const chunk of createReadStream(path)) digest.update(chunk)
  return digest.digest("hex")
}

export async function checkFiles(root: string) {
  const manifest = join(root, "release.json")
  if (!lstatSync(root).isDirectory() || !lstatSync(manifest).isFile() || lstatSync(manifest).size > 1048576)
    throw Error("Expected the Work package and its release manifest")
  const release = JSON.parse(readFileSync(manifest, "utf8"))
  if (release.version !== 1 || release.platform !== process.platform || release.arch !== process.arch)
    throw Error("Use a Work package built for " + process.platform + " " + process.arch)
  const hashes: Record<string,string> = release.hashes
  if (!hashes || typeof hashes !== "object" || Array.isArray(hashes) || !Array.isArray(release.pages) ||
      !["bin/norn","work.js","web/index.html","web/routes.json","definitions/studio-ui/norn.json"].every(key => Object.hasOwn(hashes,key)))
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
        if (!entry.isFile() || !missing.delete(file)) throw Error("Unexpected package file " + file)
        if (await fileHash(join(root,file)) !== hashes[file]) throw Error("Package file changed. Restore " + file)
      }
    }
  }
  await inspect("")
  if (missing.size) throw Error("Missing package file " + missing.values().next().value)
  const { base, origin } = JSON.parse(readFileSync(join(root,"web/routes.json"),"utf8"))
  if ((base && base !== "/work/") || Boolean(base) !== Boolean(origin) ||
      (origin && (typeof origin !== "string" || new URL(origin).origin !== origin || new URL(origin).protocol !== "https:")))
    throw Error("Expected a loopback sample or the Studio HTTPS mount")
  return { origin: (origin || null) as string | null, files: Object.keys(hashes).length, platform: release.platform, arch: release.arch,
    interface: release.interface as string, pages: release.pages as { id:string; definition:string; content:string; receipt:string }[] }
}
