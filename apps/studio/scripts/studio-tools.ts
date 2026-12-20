import { createHash } from "node:crypto"
import { createReadStream } from "node:fs"
import { lstat } from "node:fs/promises"
import { join, resolve } from "node:path"
import { pathToFileURL } from "node:url"

const sdk = (file:string) => import(pathToFileURL(resolve(file)).href)

async function reader(revision:string) {
  const { fromSet, fromSets, builtContract, hostTriple, setMetadata, prebuiltWebTools } = await sdk("scripts/tools.mjs")
  const triple = hostTriple()
  let directory = ""
  for (const name of ["contract","exact-web-js","exact-filesystem","markdown.wasm","motion.wasm","markup-editor.wasm","textflow.wasm"]) {
    const match = fromSet(name,"built",process.env,{requireVerifiedBuild:true,rehash:true})
    if (!match) throw Error("Missing or stale "+name+" for "+triple)
    const {set,product,path} = match
    if (!directory) directory = set.dir
    if (set.dir !== directory || set.manifest.commit !== revision || set.manifest.triple !== triple ||
        path !== join(directory,name) || product.target !== triple || fromSets(name,process.env,false)?.path !== path)
      throw Error("Mismatched Exact tool set for "+name)
    const info = await lstat(path)
    if (!info.isFile() || !info.size || info.size !== product.size) throw Error("Incomplete "+name)
    const hash = createHash("sha256")
    for await (const chunk of createReadStream(path)) hash.update(chunk)
    if (hash.digest("hex") !== product.sha256) throw Error("Invalid digest for "+name)
    if (name === "exact-web-js" && !setMetadata(set)) throw Error("Missing or stale web metadata")
  }
  if (!prebuiltWebTools({download:false}) || builtContract()?.cmd !== join(directory,"contract"))
    throw Error("Exact would select a different compiler")
  const {webCompilerFrom} = await sdk("host/web-js/module.mjs")
  const selected = webCompilerFrom()
  if (selected?.set?.dir !== directory || selected.path !== join(directory,"exact-web-js"))
    throw Error("Exact would select a different web reader")
  return selected.path
}

try {
  const revision = process.argv[2]
  if (!revision || !/^[0-9a-f]{40}$/.test(revision)) throw Error("Missing Exact checkout revision")
  console.log(await reader(revision))
} catch (error) {
  console.error(error instanceof Error ? error.message : "Exact tools unavailable")
  process.exitCode = 1
}
