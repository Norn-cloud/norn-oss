import { parseSource, stringLiteral } from "./source-ast.ts"
import { lstatSync, readFileSync, realpathSync, readdirSync } from "node:fs"
import { isAbsolute, relative, resolve, sep } from "node:path"
import { isDeepStrictEqual } from "node:util"
import * as Schema from "effect/Schema"
import { adapters } from "../exact/operations.ts"
import { AppProjectionSchema, CompanyObjectSchema, decodeStrict, type Mutable } from "../exact/studio-schema.ts"
import type { WorkAdapter } from "../exact/work-items.ts"
import { pageFields } from "./page-source.ts"
import { workDeclarations } from "./view-page-source.ts"

const moduleKeyPattern = /^[a-z][a-z0-9-]{0,47}$/
const sourceNamePattern = /^[A-Z][A-Za-z0-9_]{0,63}$/
const actionNamePattern = /^[a-z][a-z0-9_]{0,63}$/
const previewSources = new Set(["purchasing","drawer"])
export const isPreviewSource = (name:string) => previewSources.has(name)

const project = Schema.Struct({
  format:Schema.Literal("norn-project/1"),name:Schema.String,sources:Schema.Array(Schema.String),
  scope:Schema.optional(Schema.Struct({orgId:Schema.String,environmentId:Schema.String})),
  timezone:Schema.optional(Schema.NullOr(Schema.String)),
  basePacks:Schema.optional(Schema.Array(Schema.String)),
})
const lock=Schema.Struct({
  format:Schema.Literal("norn-pack-lock/2"),
  packs:Schema.Record(Schema.String,Schema.Struct({
    target:Schema.String,packKind:Schema.optional(Schema.Literal("source-v2")),
  })),
})

export const WorkModuleManifestSchema = Schema.Struct({
  source:Schema.String.check(Schema.isPattern(sourceNamePattern)),
  file:Schema.String.check(Schema.isPattern(moduleKeyPattern)),
  screen:Schema.optional(Schema.String.check(Schema.isPattern(moduleKeyPattern))),
  imports:Schema.Array(Schema.String.check(Schema.isPattern(actionNamePattern))).check(Schema.isMaxLength(32)),
  setup:Schema.Array(Schema.String.check(Schema.isPattern(actionNamePattern))).check(Schema.isMaxLength(32)),
})
export type WorkModuleManifest = Mutable<typeof WorkModuleManifestSchema.Type>

const Stem=Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_-]{0,62}$/))
export const ReportPagesSchema=Schema.Array(Schema.Struct({
    id:Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9-]{0,39}$/)),
    source:Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}\.[A-Z][a-zA-Z0-9_]{0,63}$/)),
    file:Stem,screen:Stem,
  })).check(Schema.isMinLength(1),Schema.isMaxLength(24))

export const StudioPackManifestSchema = Schema.Struct({
  format:Schema.Literal("norn-studio-pack/1"),
  summary:Schema.String,
  object:CompanyObjectSchema,
  apps:Schema.Array(AppProjectionSchema).check(Schema.isMinLength(1),Schema.isMaxLength(12)),
  module:Schema.optional(WorkModuleManifestSchema),
  reports:Schema.optionalKey(ReportPagesSchema),
})

export type WorkModule = {
  id: string
  packId: string
  namespace: string
  source: Capitalize<string>
  file: string
  screen: string
  domainPath: string
  screenPath: string
  imports: readonly string[]
  setup: readonly string[]
}

function inside(parent:string,child:string) {
  const path=relative(parent,child)
  return path==="" || (!path.startsWith(".."+sep) && path!==".." && !isAbsolute(path))
}

function projectDir(path:string) {
  const stat=lstatSync(path)
  if (!stat.isDirectory() || stat.isSymbolicLink() || realpathSync(path)!==path)
    throw Error("App packs must stay inside regular project directories without symbolic links.")
  return path
}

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

export function projectTimezone(dir:string) {
  const path=resolve(dir,"../norn.json")
  return lstatSync(path,{throwIfNoEntry:false}) ? readProject(path).timezone ?? undefined : undefined
}

function readLock(dir:string):unknown {
  const path=resolve(dir,"../norn-packs.lock.json")
  return lstatSync(path,{throwIfNoEntry:false}) ? JSON.parse(projectFile(path)) : undefined
}

function collectApps(manifest:typeof project.Type,installed?:unknown) {
  const {sources,basePacks=[]}=manifest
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
  return [...names]
}

const viewPack=/^[a-z][a-z0-9-]{0,51}$/

function reportIds(dir:string,manifest:typeof project.Type,installed?:unknown) {
  const bases=new Set(manifest.basePacks)
  const ids=new Set<string>()
  const add=(id:string,target:string,locked=false)=>{
    if (bases.has(target) || bases.has(target+"/src")) return
    if (!target.split("/").every(part=>/^[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(part)))
      throw Error("Install Studio packs inside this project at packs/<id>.")
    const folder=resolve(dir,"..",target)
    const file=resolve(folder,"studio.json")
    if (!lstatSync(file,{throwIfNoEntry:false})) return
    projectDir(folder)
    const spec:unknown=JSON.parse(projectFile(file))
    if (typeof spec!=="object" || !spec || !("format" in spec) || spec.format!=="norn-studio-views/1") return
    if (!viewPack.test(id) || target!=="packs/"+id) throw Error("Install Studio report packs at packs/<id>.")
    if (locked && !lstatSync(resolve(folder,"norn.json"),{throwIfNoEntry:false}))
      throw Error("Declare src in norn.json inside the installed report pack.")
    ids.add(id)
  }
  for(const path of manifest.sources) {
    const id=/^packs\/([^/]+)\/src$/.exec(path)?.[1]
    if (id) add(id,"packs/"+id)
  }
  if (installed!==undefined) {
    const {packs}=Schema.decodeUnknownSync(lock)(installed)
    for (const [id,entry] of Object.entries(packs)) if (entry.packKind==="source-v2") add(id,entry.target,true)
  }
  return [...ids].sort()
}

export function viewPackIds(dir:string) {
  return reportIds(dir,readProject(resolve(dir,"../norn.json")),readLock(dir))
}

export function catalogManifest(dir:string) {
  const manifest=readProject(resolve(dir,"../norn.json")), installed=readLock(dir)
  return appSources(manifest,installed,reportIds(dir,manifest,installed))
}

export function appSources(manifest:typeof project.Type,installed?:unknown,reports:readonly string[]=[]) {
  const {format,name,scope,timezone}=manifest
  const names=[...new Set([...collectApps(manifest,installed),...reports])]
  if (!names.length) throw Error("Choose at least one typed app pack for the Work catalog.")
  return {format,name,scope,timezone,foundation:true,strictAnchoring:true,sources:names.map(id=>"packs/"+id+"/src")}
}

export function packIds(dir:string) {
  const manifest=readProject(resolve(dir,"../norn.json")),installed=readLock(dir)
  const reports=new Set(reportIds(dir,manifest,installed))
  return collectApps(manifest,installed).filter(id=>!reports.has(id))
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
  return inspectPack(dir,id,false).path
}

export function checkViewProject(dir:string,id:string) {
  return inspectPack(dir,id,true).path
}

export function checkedCatalog(dir:string) {
  const packs=[...packIds(dir).map(id=>inspectPack(dir,id,false)),...viewPackIds(dir).map(id=>inspectPack(dir,id,true))]
  if (!packs.length) throw Error("The Work package must declare at least one typed app or report pack")
  return packs
}

function inspectPack(dir:string,id:string,report:boolean) {
  if (report && !viewPack.test(id)) throw Error("Invalid report pack name.")
  const root=report ? resolve(dir,"../packs",id) : packPath(dir,id)
  const packsRoot=projectDir(resolve(dir,"../packs"))
  const path=projectDir(root)
  if (relative(packsRoot,path)!==id) throw Error("Install Studio app packs at packs/<id>.")
  const manifest=resolve(path,"norn.json")
  if (!report || lstatSync(manifest,{throwIfNoEntry:false})) {
    const {name,sources}=readProject(manifest)
    if (name!==id || sources.length!==1 || sources[0]!=="src")
      throw Error("An app pack must declare its name and typed source directory.")
  }
  const files=new Set<string>()
  const folders=new Set(["src","exact","scenarios"])
  function inspect(folder:string,relativePath:string) {
    for (const entry of readdirSync(folder,{withFileTypes:true})) {
      if (!/^[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(entry.name) || entry.isSymbolicLink())
        throw Error("App packs need named files without symbolic links.")
      const child=resolve(folder,entry.name)
      const key=relativePath ? relativePath+"/"+entry.name : entry.name
      if (entry.isDirectory()) {
        if (!folders.has(key)) throw Error("Unexpected app pack directory "+key)
        projectDir(child)
        if (!inside(path,child)) throw Error("App packs must stay inside regular project directories without symbolic links.")
        inspect(child,key)
      } else {
        const valid=key==="norn.json" || key==="studio.json" ||
          (relativePath==="src" && key.endsWith(report ? ".ts" : ".norn.ts")) ||
          (relativePath==="exact" && key.endsWith(".screen.ts")) ||
          (relativePath==="scenarios" && key.endsWith(".json"))
        if (!entry.isFile() || !valid) throw Error("Unexpected app pack file "+key)
        projectFile(child)
        if (!inside(path,child)) throw Error("App packs must stay inside regular project directories without symbolic links.")
        files.add(key)
      }
    }
  }
  inspect(path,"")
  if (report && ![...files].some(file=>file.startsWith("exact/")))
    throw Error("Choose a typed report screen in exact/.")
  if (!files.has("studio.json") || ![...files].some(file=>file.startsWith("src/")))
    throw Error("App packs need a Studio projection and typed Norn source.")
  return {id,path,files}
}

function inferScreenSource(code:string,screen:string,id:string) {
  if (Buffer.byteLength(code)>16384 || code.startsWith("#!"))
    throw Error("Invalid page source")
  const source=parseSource(code,"Invalid page source")
  const {source:name,fields:[pageId]}=pageFields(source)
  if (!sourceNamePattern.test(name)) throw Error("Invalid source object in "+screen+".screen.ts.")
  if (!stringLiteral(pageId) || pageId.value!==id) throw Error("Screen page id does not match app pack "+id+".")
  return name
}

function registeredAdapter(id:string,adapter?:WorkAdapter) {
  const registered=adapters.find(item=>item.id===id)
  if (!registered) throw Error("Unregistered application")
  if (adapter && (adapter.id!==registered.id || adapter.namespace!==registered.namespace ||
      !isDeepStrictEqual(adapter.roles,registered.roles) || !isDeepStrictEqual(adapter.actions,registered.actions)))
    throw Error("Unregistered application")
  return registered
}

function sameSet(left:readonly string[],right:readonly string[]) {
  const a=new Set(left),b=new Set(right)
  return a.size===left.length && b.size===right.length && a.size===b.size && [...a].every(item=>b.has(item))
}

function resolvePackModule(dir:string,packId:string):WorkModule|null {
  const folder=checkPackProject(dir,packId)
  const manifest=decodeStrict(StudioPackManifestSchema,JSON.parse(projectFile(resolve(folder,"studio.json"))))
  const key=packId.slice(4)
  if (manifest.object.kind==="records") {
    if (manifest.module!==undefined) throw Error("Record app pack "+packId+" cannot declare a native module.")
    return null
  }
  if (manifest.object.kind!==key) throw Error("The app pack does not match its finance definition.")
  const registered=registeredAdapter(key)
  if (manifest.object.source!==registered.namespace || manifest.apps.some(app=>app.source!==registered.namespace))
    throw Error("App pack namespace does not match registered adapter "+key+".")
  if (!sameSet(Object.keys(manifest.object.bindings),registered.roles))
    throw Error("App pack role bindings do not match registered adapter "+key+".")
  const srcFolder=projectDir(resolve(folder,"src"))
  const srcStems=readdirSync(srcFolder,{withFileTypes:true})
    .filter(entry=>entry.isFile() && entry.name.endsWith(".norn.ts"))
    .map(entry=>entry.name.slice(0,-8))
  let file:string
  if (manifest.module) {
    file=manifest.module.file
    if (!srcStems.includes(file)) throw Error("Declared module source file is missing in "+packId+".")
  } else {
    if (srcStems.length!==1) throw Error("Declare module.file in studio.json for "+packId+".")
    file=srcStems[0]!
    if (!moduleKeyPattern.test(file)) throw Error("Invalid module source file in "+packId+".")
  }
  if (srcStems.length!==1) throw Error("The app pack has unbound typed source files.")
  if (file==="pack" || isPreviewSource(file)) throw Error("The module name is reserved by Studio.")
  const domainFile=resolve(srcFolder,file+".norn.ts")
  if (!inside(srcFolder,domainFile)) throw Error("Invalid module source file in "+packId+".")
  const domainCode=projectFile(domainFile)
  const parsed=workDeclarations(domainCode)
  if (parsed.namespace!==registered.namespace)
    throw Error("Typed domain namespace does not match registered adapter "+key+".")
  const registeredShorts=registered.actions.map(action=>{
    if (!action.startsWith(registered.namespace+".")) throw Error("Action outside installed domain")
    return action.slice(registered.namespace.length+1)
  })
  if (!sameSet([...parsed.actions],registeredShorts))
    throw Error("Typed domain actions do not match registered adapter "+key+".")
  const screen=manifest.module?.screen ?? key
  const exactFolder=projectDir(resolve(folder,"exact"))
  const screenFile=resolve(exactFolder,screen+".screen.ts")
  if (!inside(exactFolder,screenFile)) throw Error("Invalid module screen file in "+packId+".")
  const screenCode=projectFile(screenFile)
  const source=inferScreenSource(screenCode,screen,key)
  if (manifest.module && manifest.module.source!==source)
    throw Error("The declared source object does not match the page in "+packId+".")
  const declaredObject=parsed.objects.get(source)
  if (!declaredObject || !declaredObject.exported || declaredObject.name!==source)
    throw Error("Declared module source object "+source+" is missing in "+packId+".")
  const origins = manifest.module ?? registered.origins
  const imports = origins?.imports ?? []
  const setup = origins?.setup ?? []
  const classified = [...imports,...setup]
  if (new Set(classified).size !== classified.length)
    throw Error("Module imports and setup actions must be unique and disjoint in "+packId+".")
  if (classified.some(action=>!parsed.actions.has(action)))
    throw Error("Declared module actions must belong to registered adapter "+key+".")
  if (imports.length && !registered.planImport)
    throw Error("Import actions require a registered import adapter for "+packId+".")
  if (!sameSet(imports,registered.origins?.imports ?? []) || !sameSet(setup,registered.origins?.setup ?? []))
    throw Error("Declared module action origins do not match the installed adapter in "+packId+".")
  return {
    id:key,packId,namespace:registered.namespace,source:source as Capitalize<string>,
    file,screen,domainPath:domainFile,screenPath:screenFile,imports,setup,
  }
}

export function workModules(dir:string):WorkModule[] {
  const seenIds=new Set<string>(),seenNamespaces=new Set<string>(),seenFiles=new Set<string>()
  const result:WorkModule[]=[]
  for (const packId of packIds(dir)) {
    const module=resolvePackModule(dir,packId)
    if (!module) continue
    if (seenIds.has(module.id) || seenNamespaces.has(module.namespace) || seenFiles.has(module.file))
      throw Error("Duplicate app pack module identity in "+packId+".")
    seenIds.add(module.id)
    seenNamespaces.add(module.namespace)
    seenFiles.add(module.file)
    result.push(module)
  }
  return result
}

export function installedAdapters(dir:string) {
  const available=new Set(workModules(dir).map(entry=>entry.id))
  return adapters.filter(adapter=>available.has(adapter.id))
}

export function workModule(dir:string,id:string,adapter?:WorkAdapter):WorkModule {
  if (!moduleKeyPattern.test(id)) throw Error("Unregistered application")
  const registered=registeredAdapter(id,adapter)
  const matches=workModules(dir).filter(module=>module.id===registered.id)
  if (matches.length!==1) throw Error("Unregistered application")
  return matches[0]!
}

export function domainPath(dir:string,name:string) {
  if (isPreviewSource(name)) {
    const file=resolve(dir,name+".norn.ts")
    projectFile(file)
    return file
  }
  if (!moduleKeyPattern.test(name)) throw Error("Unknown domain source.")
  const matches=workModules(dir).filter(module=>module.file===name)
  if (matches.length>1) throw Error("Ambiguous domain source.")
  if (matches.length===1) return matches[0]!.domainPath
  throw Error("Unknown domain source.")
}

export function screenPath(dir:string,id:string) {
  return workModule(dir,id).screenPath
}
