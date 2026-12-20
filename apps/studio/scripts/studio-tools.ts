import { createHash } from "node:crypto"
import { createReadStream } from "node:fs"
import { lstat, mkdir, readdir, readFile, symlink, unlink } from "node:fs/promises"
import { isAbsolute, join, resolve } from "node:path"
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
        path !== join(directory,name) || product.target !== triple ||
        !Array.isArray(product.inputs) || !product.inputs.length || fromSets(name,process.env,false)?.path !== path)
      throw Error("Mismatched Exact tool set for "+name)
    const info = await lstat(path)
    if (!info.isFile() || !info.size || info.size !== product.size) throw Error("Incomplete "+name)
    const hash = createHash("sha256")
    for await (const chunk of createReadStream(path)) hash.update(chunk)
    if (hash.digest("hex") !== product.sha256) throw Error("Invalid digest for "+name)
    if (name === "exact-web-js" &&
        (!Array.isArray(set.manifest.metadata?.inputs) || !set.manifest.metadata.inputs.length || !setMetadata(set)?.packages?.length))
      throw Error("Missing or stale web metadata")
  }
  if (!prebuiltWebTools({download:false}) || builtContract()?.cmd !== join(directory,"contract"))
    throw Error("Exact would select a different compiler")
  const {webCompilerFrom} = await sdk("host/web-js/module.mjs")
  const selected = webCompilerFrom()
  if (selected?.set?.dir !== directory || selected.path !== join(directory,"exact-web-js"))
    throw Error("Exact would select a different web reader")
  return selected.path
}

async function select(revision:string, home:string) {
  const { hostTriple } = await sdk("scripts/tools.mjs")
  const triple = hostTriple()
  const cache = join(".cache","exact","tools",triple)
  const directory = resolve(process.env.HOME!,cache)
  const isolated = join(home,cache)
  await mkdir(isolated,{recursive:true})
  const entries = await readdir(directory,{withFileTypes:true}).catch((error: NodeJS.ErrnoException)=>{
    if (error.code === "ENOENT") return []
    throw error
  })
  const candidates: {path:string;built:number}[] = []
  for (const entry of entries) {
    if (!entry.isDirectory() || entry.name.includes(".")) continue
    const path = join(directory,entry.name)
    try {
      const manifest = JSON.parse(await readFile(join(path,"manifest.json"),"utf8"))
      if (manifest.commit === revision && manifest.triple === triple && manifest.source === "built" &&
          manifest.verifiedBuild === true && Number.isSafeInteger(manifest.built))
        candidates.push({path,built:manifest.built})
    } catch { continue }
  }
  process.env.HOME = home
  const exact = join(isolated,"pinned")
  let problem:unknown = Error("Missing or stale contract for "+triple)
  for (const {path} of candidates.sort((a,b)=>b.built-a.built)) {
    await symlink(path,exact,"dir")
    try { return await reader(revision) }
    catch (error) {
      problem = error
      await unlink(exact)
    }
  }
  throw problem
}

try {
  const revision = process.argv[2]
  if (!revision || !/^[0-9a-f]{40}$/.test(revision)) throw Error("Missing Exact checkout revision")
  const home = process.argv[3]
  if (!home || !isAbsolute(home) || !process.env.HOME || (await readdir(home)).length)
    throw Error("Expected an empty private tool directory")
  console.log(await select(revision,home))
} catch (error) {
  console.error(error instanceof Error ? error.message : "Exact tools unavailable")
  process.exitCode = 1
}
