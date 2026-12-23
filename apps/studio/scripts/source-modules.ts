import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { readFile } from "node:fs/promises"
import { dirname, isAbsolute, join, resolve } from "node:path"
import { tmpdir } from "node:os"
import { isDeepStrictEqual } from "node:util"
import ts from "typescript"
import { Option, Schema } from "effect"
import { DraftTypeSchema, type Blueprint, type DraftLink, type DraftType, type InstalledModule, type InstalledObject } from "../exact/studio-schema.ts"
import { plainName } from "../exact/model-graph.ts"
import { exportedObjects } from "./view-page-source.ts"
import { nativeCli } from "./native-cli.ts"
import { hash } from "./screen-admission.ts"
import { ours, told } from "./studio-told.ts"

export type SourceModule = { path:string; source:string }
export type FirstRoles = Record<string,string[]>
type Target = { id:string; environmentId:string }

const suffix = ".norn.ts"
const owned = /^[a-z][a-z0-9_]{0,63}$/
export const installer = "@source"
export const namespaceOf = (module:SourceModule) => module.path.slice(0,-suffix.length)
export const stagedSource = (namespace:string) => "source_"+namespace+suffix
export const rootOf = (id:string) => id.split(".")[0]!

const record = (value:unknown):value is Record<string,unknown> => !!value && typeof value==="object" && !Array.isArray(value)
const names = (value:unknown) => Array.isArray(value) ? value.filter(item=>typeof item==="string") : []

function linkImports(namespace:string,file:string,source:string,installed:ReadonlyMap<string,string>) {
  let linked=source
  const statements=ts.createSourceFile(file,source,ts.ScriptTarget.Latest).statements
  for (const statement of [...statements].reverse()) {
    if (!ts.isImportDeclaration(statement) && !ts.isExportDeclaration(statement)) continue
    const target=statement.moduleSpecifier
    if (!target || !ts.isStringLiteral(target) || !target.text.startsWith(".")) continue
    const owner=installed.get(resolve(dirname(file),target.text))
    if (!owner) throw Error(told("The module {name} imports {file}, which is not an installed module. Install that file too.",{name:namespace,file:target.text}))
    linked=linked.slice(0,target.end-target.text.length-2)+JSON.stringify("./"+stagedSource(owner))+linked.slice(target.end)
  }
  return linked
}

export async function readSources(paths:Record<string,string>):Promise<SourceModule[]> {
  const entries=Object.entries(paths).sort(([a],[b])=>a<b ? -1 : 1)
  for (const [namespace,file] of entries) if (!owned.test(namespace) || !isAbsolute(file) || !file.endsWith(".ts")) throw Error("Invalid typed source registry")
  const installed=new Map(entries.map(([namespace,file])=>[resolve(file),namespace]))
  return Promise.all(entries.map(async ([namespace,file]) => ({path:namespace+suffix,source:linkImports(namespace,file,await readFile(file,"utf8"),installed)})))
}

export function checkSources(project:Blueprint,sources:readonly SourceModule[]) {
  const expected=(project.modules ?? []).map(({namespace,digest})=>[namespace,digest])
  if (!isDeepStrictEqual(expected,sources.map(module=>[namespaceOf(module),hash(module.source)])))
    throw Error(told("The installed source differs from this release. Restart the workspace to install it.",{}))
}

const decodeType=Schema.decodeUnknownOption(DraftTypeSchema,{onExcessProperty:"error"})
function describeObjects(module:SourceModule,entities:Map<string,Record<string,unknown>>):InstalledObject[] {
  const namespace=namespaceOf(module), bindings=exportedObjects(module.source)
  return [...entities].filter(([id])=>rootOf(id)===namespace).sort(([a],[b])=>a<b ? -1 : 1).map(([id,object]) => {
    const name=id.slice(namespace.length+1), binding=bindings.get(name)
    const fields=Object.entries(record(object.properties) ? object.properties : {}).flatMap(([name,value])=>{
      const type=decodeType(record(value) ? value.type : undefined)
      return Option.isSome(type) ? [{name,type:type.value as DraftType}] : []
    })
    const links=Object.entries(record(object.links) ? object.links : {}).flatMap(([name,value]):DraftLink[]=>{
      if (!record(value) || typeof value.target!=="string" || !record(value.cardinality)) return []
      const {to,required}=value.cardinality
      return [{name,target:value.target,cardinality:to==="one" ? required ? "one" : "optional" : required ? "oneOrMore" : "many"}]
    })
    return {name,...(binding ? {binding} : {}),fields,links}
  })
}

const Failures=Schema.fromJsonString(Schema.Struct({failures:Schema.Array(Schema.Struct({file:Schema.String,
  diagnostics:Schema.Array(Schema.Struct({message:Schema.String,start:Schema.optional(Schema.Struct({line:Schema.Number}))}))}))}))
function compileFailure(output:string) {
  const failures=Option.match(Schema.decodeUnknownOption(Failures)(output.trim()),{onNone:()=>[],onSome:value=>value.failures})
  const [first]=failures.flatMap(({file,diagnostics})=>diagnostics.map(({message,start})=>file+(start ? " line "+start.line : "")+": "+message+"."))
  return first ?? output.trim().slice(0,600)
}

export function describeSources(target:Target,sources:readonly SourceModule[]):InstalledModule[] {
  const entities=new Map<string,Record<string,unknown>>()
  if (!sources.length) return []
  const staging=mkdtempSync(join(tmpdir(),"norn-source-"))
  try {
    for (const module of sources) writeFileSync(join(staging,stagedSource(namespaceOf(module))),module.source,{flag:"wx",mode:0o600})
    const result=Bun.spawnSync([nativeCli(),"compile",staging,"--org",target.id,"--env",target.environmentId],{timeout:20_000,cwd:staging})
    if (result.exitCode!==0) throw Error(told("The source does not compile. {details}",{details:compileFailure((result.stderr.toString() || result.stdout.toString()).replaceAll(staging,"source").replace(/\bsource_(?=[a-z0-9_]+\.norn\.ts)/g,""))}))
    const artifacts:unknown=JSON.parse(result.stdout.toString())
    if (!Array.isArray(artifacts)) throw Error(told("The installed source has no compiled definitions.",{}))
    const roles=new Map(sources.map(module=>[namespaceOf(module),new Set<string>()]))
    const found=new Set<string>()
    for (const artifact of artifacts) {
      if (!record(artifact) || typeof artifact.artifactId!=="string" || !record(artifact.payload)) throw Error(told("The installed source has an invalid definition.",{}))
      const extensions=record(artifact.payload.extensions) ? artifact.payload.extensions["norn.v2/1.0.0"] : undefined
      if (record(extensions) && extensions.synthesizedStub===true) continue
      const namespace=rootOf(artifact.artifactId), held=roles.get(namespace)
      if (!held) throw Error(told("The installed source declares {id}, but no installed module owns the name {name}.",{id:artifact.artifactId,name:namespace}))
      found.add(namespace)
      if (artifact.artifactId.endsWith(".entity") && record(extensions) && record(extensions.object)) entities.set(artifact.artifactId.slice(0,-7),extensions.object)
      const access=record(extensions) && record(extensions.access) ? extensions.access : {}
      for (const role of [...names(access.roles),...record(access.grants) ? Object.keys(access.grants) : [],...record(access.reveal) ? Object.keys(access.reveal) : []]) held.add(role)
    }
    return sources.map(module=>{
      const namespace=namespaceOf(module)
      if (!found.has(namespace)) throw Error(told("The installed module {name} does not declare its own name.",{name:namespace}))
      return {namespace,digest:hash(module.source),roles:[...roles.get(namespace)!].sort(),objects:describeObjects(module,entities)}
    })
  } finally { rmSync(staging,{recursive:true,force:true}) }
}

function mentions(value:unknown,visit:(id:string)=>void) {
  if (typeof value==="string") for (const [id] of value.matchAll(/\b[a-z][a-z0-9_]*\.[A-Z][A-Za-z0-9]*\b/g)) visit(id)
  else if (Array.isArray(value)) for (const item of value) mentions(item,visit)
  else if (record(value)) for (const item of Object.values(value)) mentions(item,visit)
}

export function moduleUses(project:Blueprint) {
  const uses:{part:string;id:string}[]=[]
  for (const domain of project.domains ?? []) {
    for (const object of domain.objects) mentions(object,id=>uses.push({part:object.title || plainName(object.name),id}))
    for (const declaration of domain.declarations) mentions(declaration.spec,id=>uses.push({part:plainName(declaration.id),id}))
  }
  for (const object of project.objects) for (const id of Object.values(object.bindings)) uses.push({part:object.name,id})
  return uses
}

const listed = (parts:string[]) => [...new Set(parts)].join(", ")

export function installModules(live:Blueprint,modules:InstalledModule[],firstRoles:FirstRoles,people:readonly {id:string}[]):Blueprint | undefined {
  const before=live.modules ?? []
  if (isDeepStrictEqual(before,modules)) return
  const known=new Map(before.map(module=>[module.namespace,module]))
  for (const {namespace} of before) if (!modules.some(module=>module.namespace===namespace))
{
    const roles=new Set(known.get(namespace)!.roles)
    const parts=listed(moduleUses(live).filter(use=>rootOf(use.id)===namespace || roles.has(use.id)).map(use=>use.part))
    throw Error(parts ? told("Keep the installed module {name}. These Studio parts use it: {parts}.",{name:namespace,parts:ours(parts)}) : told("Keep the installed module {name}. Its records stay in this workspace.",{name:namespace}))
  }
  const project=structuredClone(live)
  const was=new Set(before.flatMap(module=>module.roles)), now=new Set(modules.flatMap(module=>module.roles))
  const gone=new Set([...was].filter(role=>!now.has(role)))
  const namespaces=new Set(modules.map(module=>module.namespace)), types=new Set(modules.flatMap(module=>module.objects.map(object=>module.namespace+"."+object.name)))
  const broken=moduleUses(live).filter(use=>gone.has(use.id) || (namespaces.has(rootOf(use.id)) && use.id.includes(".") && !types.has(use.id)))
  if (broken.length) throw Error(told("The updated source no longer has {names}. These Studio parts use it: {parts}.",{names:ours(listed(broken.map(use=>use.id))),parts:ours(listed(broken.map(use=>use.part)))}))
  project.modules=modules
  project.duties=project.duties.filter(duty=>!gone.has(duty.id))
  project.assignments=project.assignments.filter(grant=>!gone.has(grant.duty))
  for (const group of project.groups ?? []) group.duties=group.duties.filter(duty=>!gone.has(duty))
  for (const id of now) if (!project.duties.some(duty=>duty.id===id)) project.duties.push({id,label:plainName(id)})
  const fresh=new Set(modules.filter(module=>!known.has(module.namespace)).flatMap(module=>module.roles).filter(role=>!was.has(role)))
  for (const [user,roles] of Object.entries(firstRoles)) for (const duty of roles) {
    if (!people.some(person=>person.id===user)) throw Error(told("First roles name someone outside this workspace.",{}))
    if (!now.has(duty)) {
      if (was.has(duty)) continue
      throw Error(told("No installed module uses the first role {name}.",{name:duty}))
    }
    if (fresh.has(duty) && !project.assignments.some(grant=>grant.user===user && grant.duty===duty)) project.assignments.push({user,duty})
  }
  return project
}
