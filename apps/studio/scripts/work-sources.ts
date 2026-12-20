import { lstatSync, readFileSync, realpathSync, readdirSync } from "node:fs"
import { resolve } from "node:path"
import * as Schema from "effect/Schema"

const project = Schema.Struct({
  format:Schema.Literal("norn-project/1"),name:Schema.String,sources:Schema.Array(Schema.String),
  scope:Schema.optional(Schema.Struct({orgId:Schema.String,environmentId:Schema.String})),
  basePacks:Schema.optional(Schema.Array(Schema.String)),
})
const lock=Schema.Struct({
  format:Schema.Literal("norn-pack-lock/2"),
  packs:Schema.Record(Schema.String,Schema.Struct({
    target:Schema.String,packKind:Schema.optional(Schema.Literal("source-v2")),
  })),
})
export function projectFile(path:string) {
  const stat=lstatSync(path)
  if (!stat.isFile() || (stat.mode & 0o111)!==0 || stat.size>1_048_576 || realpathSync(path)!==path)
    throw Error("Use regular files inside the installed Norn project.")
  const source=readFileSync(path,"utf8")
  if (source.startsWith("#!")) throw Error("App sources cannot include an interpreter launcher.")
  return source
}

function readProject(path:string) {
  return Schema.decodeUnknownSync(project)(JSON.parse(projectFile(path)))
}

export function catalogManifest(dir:string) {
  const path=resolve(dir,"../norn-packs.lock.json")
  const installed:unknown=lstatSync(path,{throwIfNoEntry:false}) ? JSON.parse(projectFile(path)) : undefined
  return appSources(readProject(resolve(dir,"../norn.json")),installed)
}

export function appSources(manifest:typeof project.Type,installed?:unknown) {
  const {format,name,scope,sources,basePacks=[]}=manifest
  const names=new Set(declaredApps(sources))
  if (installed!==undefined) {
    const {packs}=Schema.decodeUnknownSync(lock)(installed)
    for (const [id,entry] of Object.entries(packs)) {
      if (entry.packKind!=="source-v2" || !id.startsWith("app-")) continue
      if (basePacks.includes(entry.target) || basePacks.includes(entry.target+"/src")) continue
      if (!/^app-[a-z][a-z0-9-]{0,47}$/.test(id) || entry.target!=="packs/"+id)
        throw Error("Install Studio app packs at packs/<id>.")
      names.add(id)
    }
  }
  if (!names.size) throw Error("Choose at least one typed app pack for the Work catalog.")
  return {format,name,scope,foundation:true,strictAnchoring:true,sources:[...names].map(id=>"packs/"+id+"/src")}
}

export function packIds(dir:string) {
  return declaredApps(readProject(resolve(dir,"../norn.json")).sources)
}

function declaredApps(sources:readonly string[]) {
  const names=sources.flatMap(source=>{
    const id=/^packs\/(app-[a-z][a-z0-9-]{0,47})\/src$/.exec(source)?.[1]
    return id ? [id] : []
  })
  if (new Set(names).size!==names.length) throw Error("Choose one source directory per app pack.")
  return names
}

export function packPath(dir:string,id:string) {
  if (!/^app-[a-z][a-z0-9-]{0,47}$/.test(id)) throw Error("Invalid app pack name.")
  return resolve(dir,"../packs",id)
}

export function checkPackProject(dir:string,id:string) {
  const path=packPath(dir,id)
  const {name,sources}=readProject(resolve(path,"norn.json"))
  if (name!==id || sources.length!==1 || sources[0]!=="src")
    throw Error("An app pack must declare its name and typed source directory.")
  const files=new Set<string>()
  const folders=new Set(["src","exact","scenarios"])
  function inspect(folder:string,relative:string) {
    for (const entry of readdirSync(folder,{withFileTypes:true})) {
      if (!/^[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(entry.name) || entry.isSymbolicLink())
        throw Error("App packs need named files without symbolic links.")
      const child=resolve(folder,entry.name)
      const key=relative ? relative+"/"+entry.name : entry.name
      if (entry.isDirectory()) {
        if (!folders.has(key)) throw Error("Unexpected app pack directory "+key)
        inspect(child,key)
      } else {
        const valid=key==="norn.json" || key==="studio.json" ||
          (relative==="src" && key.endsWith(".norn.ts")) ||
          (relative==="exact" && key.endsWith(".screen.ts")) ||
          (relative==="scenarios" && key.endsWith(".json"))
        if (!entry.isFile() || !valid) throw Error("Unexpected app pack file "+key)
        projectFile(child)
        files.add(key)
      }
    }
  }
  inspect(path,"")
  if (!files.has("studio.json") || ![...files].some(file=>file.startsWith("src/")))
    throw Error("App packs need a Studio projection and typed Norn source.")
  return path
}

export function domainPath(dir:string,name:string) {
  if (name==="cash-desk") return resolve(packPath(dir,"app-cash-count"),"src/cash-desk.norn.ts")
  if (name==="receivables") return resolve(packPath(dir,"app-receivables"),"src/receivables.norn.ts")
  if (name==="purchasing" || name==="drawer") return resolve(dir,name+".norn.ts")
  throw Error("Unknown domain source.")
}

export function screenPath(dir:string,id:string) {
  return resolve(packPath(dir,"app-"+id),"exact",id+".screen.ts")
}
