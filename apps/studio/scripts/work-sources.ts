import ts from "typescript"
import { lstatSync, readFileSync, realpathSync, readdirSync } from "node:fs"
import { isAbsolute, relative, resolve, sep } from "node:path"
import { isDeepStrictEqual } from "node:util"
import * as Schema from "effect/Schema"
import { adapters } from "../exact/operations.ts"
import { AppProjectionSchema, CompanyObjectSchema, decodeStrict, type Mutable } from "../exact/studio-schema.ts"
import type { WorkAdapter } from "../exact/work-items.ts"
import { memberCall, pageInput } from "./page-source.ts"

const moduleKeyPattern = /^[a-z][a-z0-9-]{0,47}$/
const sourceNamePattern = /^[A-Z][A-Za-z0-9_]{0,63}$/
const actionNamePattern = /^[a-z][a-z0-9_]{0,63}$/
const standardScope = ["org", "environment"] as const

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

export const WorkModuleManifestSchema = Schema.Struct({
  source:Schema.String.check(Schema.isPattern(sourceNamePattern)),
  file:Schema.String.check(Schema.isPattern(moduleKeyPattern)),
  screen:Schema.optional(Schema.String.check(Schema.isPattern(moduleKeyPattern))),
  imports:Schema.Array(Schema.String.check(Schema.isPattern(actionNamePattern))).check(Schema.isMaxLength(32)),
  setup:Schema.Array(Schema.String.check(Schema.isPattern(actionNamePattern))).check(Schema.isMaxLength(32)),
})
export type WorkModuleManifest = Mutable<typeof WorkModuleManifestSchema.Type>

export const StudioPackManifestSchema = Schema.Struct({
  format:Schema.Literal("norn-studio-pack/1"),
  summary:Schema.String,
  object:CompanyObjectSchema,
  apps:Schema.Array(AppProjectionSchema).check(Schema.isMinLength(1),Schema.isMaxLength(12)),
  module:Schema.optional(WorkModuleManifestSchema),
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

export function catalogManifest(dir:string) {
  return appSources(readProject(resolve(dir,"../norn.json")),readLock(dir))
}

export function appSources(manifest:typeof project.Type,installed?:unknown) {
  const {format,name,scope}=manifest
  const names=collectApps(manifest,installed)
  if (!names.length) throw Error("Choose at least one typed app pack for the Work catalog.")
  return {format,name,scope,foundation:true,strictAnchoring:true,sources:names.map(id=>"packs/"+id+"/src")}
}

export function packIds(dir:string) {
  return collectApps(readProject(resolve(dir,"../norn.json")),readLock(dir))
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
  const packsRoot=projectDir(resolve(dir,"../packs"))
  const path=projectDir(packPath(dir,id))
  if (relative(packsRoot,path)!==id) throw Error("Install Studio app packs at packs/<id>.")
  const {name,sources}=readProject(resolve(path,"norn.json"))
  if (name!==id || sources.length!==1 || sources[0]!=="src")
    throw Error("An app pack must declare its name and typed source directory.")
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
          (relativePath==="src" && key.endsWith(".norn.ts")) ||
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
  if (!files.has("studio.json") || ![...files].some(file=>file.startsWith("src/")))
    throw Error("App packs need a Studio projection and typed Norn source.")
  return path
}

const unwrap=(value:ts.Expression):ts.Expression=>ts.isParenthesizedExpression(value) ? unwrap(value.expression) : value

function stringLiteral(value:ts.Expression|undefined):string|undefined {
  if (!value) return undefined
  const expression=unwrap(value)
  return ts.isStringLiteral(expression) || ts.isNoSubstitutionTemplateLiteral(expression) ? expression.text : undefined
}

function stringList(value:ts.Expression|undefined):string[]|undefined {
  if (!value) return undefined
  const expression=unwrap(value)
  if (!ts.isArrayLiteralExpression(expression)) return undefined
  const items:string[]=[]
  for (const element of expression.elements) {
    const item=stringLiteral(element)
    if (item===undefined) return undefined
    items.push(item)
  }
  return items
}

function literalProperties(value:ts.Expression|undefined):Map<string,ts.Expression> {
  if (!value) throw Error("Expected an object declaration in typed Norn source.")
  const expression=unwrap(value)
  if (!ts.isObjectLiteralExpression(expression)) throw Error("Expected an object declaration in typed Norn source.")
  const map=new Map<string,ts.Expression>()
  for (const prop of expression.properties) {
    if (!ts.isPropertyAssignment(prop) || ts.isComputedPropertyName(prop.name))
      throw Error("Expected explicit literal properties in typed Norn source.")
    const key=ts.isIdentifier(prop.name) || ts.isStringLiteral(prop.name) ? prop.name.text : ""
    if (!key || map.has(key)) throw Error("Duplicate or invalid property in typed Norn source.")
    map.set(key,prop.initializer)
  }
  return map
}

function bindingTargets(value:ts.Expression|undefined):string[] {
  if (!value) return []
  const props=literalProperties(value)
  const targets:string[]=[]
  for (const target of props.values()) {
    const expression=unwrap(target)
    if (!ts.isIdentifier(expression)) throw Error("Expected typed object references in action bindings.")
    targets.push(expression.text)
  }
  return targets
}

function inspectDomainSource(code:string,fileName:string) {
  const source=ts.createSourceFile(fileName,code,ts.ScriptTarget.Latest,true,ts.ScriptKind.TS)
  const diagnostics=(source as ts.SourceFile & {parseDiagnostics?:readonly ts.Diagnostic[]}).parseDiagnostics
  if (diagnostics?.length) throw Error("Invalid typed Norn source.")
  const topLevelCalls=new Set<ts.CallExpression>()
  let domain:{symbol:string;namespace:string;scope:string[]}|undefined
  const objects=new Map<string,{symbol:string;name:string;exported:boolean;implements:string[]}>()
  const objectNames=new Set<string>()
  const actions=new Map<string,{id:string;pins:string[];produces:string[]}>()
  for (const statement of source.statements) {
    if (!ts.isVariableStatement(statement)) continue
    const exported=Boolean(statement.modifiers?.some(modifier=>modifier.kind===ts.SyntaxKind.ExportKeyword))
    for (const declaration of statement.declarationList.declarations) {
      if (!ts.isIdentifier(declaration.name) || !declaration.initializer) continue
      const init=unwrap(declaration.initializer)
      if (!ts.isCallExpression(init) || !ts.isPropertyAccessExpression(init.expression) ||
          !ts.isIdentifier(init.expression.expression) || init.expression.expression.text!=="Norn" ||
          !ts.isIdentifier(init.expression.name)) continue
      const kind=init.expression.name.text
      if (!["domain","object","action"].includes(kind)) continue
      const call=memberCall(init,"Norn")
      topLevelCalls.add(init)
      if (kind==="domain") {
        if (domain || call.args.length!==1) throw Error("Expected one Norn.domain declaration.")
        const props=literalProperties(call.args[0])
        const namespace=stringLiteral(props.get("namespace"))
        const scope=stringList(props.get("scope"))
        if (!namespace || !scope) throw Error("Norn.domain requires literal namespace and scope.")
        domain={symbol:declaration.name.text,namespace,scope}
      } else if (kind==="object") {
        if (!domain || call.args.length!==2) throw Error("Expected a scoped Norn.object declaration.")
        const owner=unwrap(call.args[0]!)
        if (!ts.isIdentifier(owner) || owner.text!==domain.symbol) throw Error("Object must belong to the declared domain.")
        const props=literalProperties(call.args[1])
        const name=stringLiteral(props.get("name"))
        if (!name || !sourceNamePattern.test(name) || objectNames.has(name) || objects.has(declaration.name.text))
          throw Error("Invalid or duplicate Norn.object declaration.")
        const scope=props.has("scope") ? stringList(props.get("scope")) : undefined
        if (props.has("scope") && !isDeepStrictEqual(scope,[...standardScope]))
          throw Error("Object scope cannot differ from org and environment.")
        const interfaces=props.has("implements") ? stringList(props.get("implements")) : []
        if (!interfaces) throw Error("Object implements must be literal interface names.")
        objectNames.add(name)
        objects.set(declaration.name.text,{symbol:declaration.name.text,name,exported,implements:interfaces})
      } else if (kind==="action") {
        if (!domain || call.args.length!==2) throw Error("Expected a scoped Norn.action declaration.")
        const owner=unwrap(call.args[0]!)
        if (!ts.isIdentifier(owner) || owner.text!==domain.symbol) throw Error("Action must belong to the declared domain.")
        const props=literalProperties(call.args[1])
        const id=stringLiteral(props.get("id"))
        if (!id || !actionNamePattern.test(id) || actions.has(id))
          throw Error("Invalid or duplicate Norn.action declaration.")
        const scope=props.has("scope") ? stringList(props.get("scope")) : undefined
        if (props.has("scope") && !isDeepStrictEqual(scope,[...standardScope]))
          throw Error("Action scope cannot differ from org and environment.")
        actions.set(id,{id,pins:bindingTargets(props.get("pins")),produces:bindingTargets(props.get("produces"))})
      }
    }
  }
  function checkNested(node:ts.Node) {
    if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression) &&
        ts.isIdentifier(node.expression.expression) && node.expression.expression.text==="Norn" &&
        ts.isIdentifier(node.expression.name) && ["domain","object","action"].includes(node.expression.name.text) &&
        !topLevelCalls.has(node))
      throw Error("Norn domain, object and action declarations must be top-level constants.")
    ts.forEachChild(node,checkNested)
  }
  checkNested(source)
  if (!domain) throw Error("Missing Norn.domain declaration.")
  for (const action of actions.values()) {
    for (const ref of [...action.pins,...action.produces])
      if (!objects.has(ref)) throw Error("Action references an undeclared object "+ref+".")
  }
  return {namespace:domain.namespace,scope:domain.scope,objects,actions}
}

function inferScreenSource(code:string,screen:string,file:string,id:string) {
  if (Buffer.byteLength(code)>16384) throw Error("Invalid page source")
  const source=ts.createSourceFile(screen+".screen.ts",code,ts.ScriptTarget.Latest,true,ts.ScriptKind.TS)
  const diagnostics=(source as ts.SourceFile & {parseDiagnostics?:readonly ts.Diagnostic[]}).parseDiagnostics
  if (diagnostics?.length) throw Error("Invalid page source")
  const expectedImport="../src/"+file+".norn.ts"
  const matchedImports:string[]=[]
  for (const statement of source.statements.slice(0,-1)) {
    if (!ts.isImportDeclaration(statement) || !ts.isStringLiteral(statement.moduleSpecifier) ||
        statement.moduleSpecifier.text!==expectedImport) continue
    if (statement.attributes || statement.importClause?.name || statement.importClause?.isTypeOnly)
      throw Error("Invalid page import")
    const named=statement.importClause?.namedBindings
    const item=named && ts.isNamedImports(named) && named.elements.length===1 && named.elements[0]
    if (!item || item.propertyName || item.isTypeOnly) throw Error("Unregistered page import")
    matchedImports.push(item.name.text)
  }
  if (matchedImports.length!==1) throw Error("Expected a single source object import in "+screen+".screen.ts.")
  const sourceName=matchedImports[0]!
  if (!sourceNamePattern.test(sourceName)) throw Error("Invalid source object in "+screen+".screen.ts.")
  const [pageId]=pageInput(source,[sourceName,expectedImport],"@norn/exact-studio/screens")
  if (!ts.isStringLiteral(pageId) || pageId.text!==id) throw Error("Screen page id does not match app pack "+id+".")
  return sourceName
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
  const domainFile=resolve(srcFolder,file+".norn.ts")
  if (!inside(srcFolder,domainFile)) throw Error("Invalid module source file in "+packId+".")
  const domainCode=projectFile(domainFile)
  const parsed=inspectDomainSource(domainCode,file+".norn.ts")
  if (parsed.namespace!==registered.namespace)
    throw Error("Typed domain namespace does not match registered adapter "+key+".")
  if (!isDeepStrictEqual(parsed.scope,[...standardScope]))
    throw Error("Typed domain scope must be org and environment in "+packId+".")
  const registeredShorts=registered.actions.map(action=>{
    if (!action.startsWith(registered.namespace+".")) throw Error("Action outside installed domain")
    return action.slice(registered.namespace.length+1)
  })
  if (!sameSet([...parsed.actions.keys()],registeredShorts))
    throw Error("Typed domain actions do not match registered adapter "+key+".")
  const screen=manifest.module?.screen ?? key
  const exactFolder=projectDir(resolve(folder,"exact"))
  const screenFile=resolve(exactFolder,screen+".screen.ts")
  if (!inside(exactFolder,screenFile)) throw Error("Invalid module screen file in "+packId+".")
  const screenCode=projectFile(screenFile)
  const source=manifest.module ? manifest.module.source : inferScreenSource(screenCode,screen,file,key)
  const declaredObject=parsed.objects.get(source)
  if (!declaredObject || !declaredObject.exported || declaredObject.name!==source)
    throw Error("Declared module source object "+source+" is missing in "+packId+".")
  const derivedImports=registeredShorts.filter(short=>
    parsed.actions.get(short)!.produces.some(symbol=>parsed.objects.get(symbol)?.implements.includes("source.Synced")))
  if (derivedImports.length && !registered.planImport)
    throw Error("Import actions require a registered import adapter for "+packId+".")
  const derivedSetup=registeredShorts.filter(short=>
    !derivedImports.includes(short) && parsed.actions.get(short)!.pins.length===0 &&
    parsed.actions.get(short)!.produces.some(symbol=>parsed.objects.get(symbol)?.implements.includes("canon.Catalog")))
  let imports:string[]=derivedImports
  let setup:string[]=derivedSetup
  if (manifest.module) {
    if (new Set(manifest.module.imports).size!==manifest.module.imports.length ||
        new Set(manifest.module.setup).size!==manifest.module.setup.length ||
        manifest.module.imports.some(action=>manifest.module!.setup.includes(action)))
      throw Error("Module imports and setup actions must be unique and disjoint in "+packId+".")
    if ([...manifest.module.imports,...manifest.module.setup].some(action=>!registeredShorts.includes(action)))
      throw Error("Declared module actions must belong to registered adapter "+key+".")
    if (manifest.module.imports.length && !registered.planImport)
      throw Error("Import actions require a registered import adapter for "+packId+".")
    if (!sameSet(manifest.module.imports,derivedImports) || !sameSet(manifest.module.setup,derivedSetup))
      throw Error("Declared module action origins do not match typed declarations in "+packId+".")
    imports=[...manifest.module.imports]
    setup=[...manifest.module.setup]
  }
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

export function workModule(dir:string,id:string,adapter?:WorkAdapter):WorkModule {
  if (!moduleKeyPattern.test(id)) throw Error("Unregistered application")
  const registered=registeredAdapter(id,adapter)
  const matches=workModules(dir).filter(module=>module.id===registered.id)
  if (matches.length!==1) throw Error("Unregistered application")
  return matches[0]!
}

export function domainPath(dir:string,name:string) {
  if (name==="purchasing" || name==="drawer") {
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
