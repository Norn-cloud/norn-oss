import { installedAdapters, workModule } from "./work-sources.ts"
import { copyDemo } from "./operations-copy.ts"
import { nativeCli } from "./native-cli.ts"
import { chmodSync, existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs"
import { delimiter, dirname, join, relative, resolve, sep } from "node:path"
import { runOperationsHost, type OperationsHostUser } from "./operations-host.ts"
import { addPack } from "./studio-packs.ts"
import { checkedStudioPacks } from "./hosted-project.ts"
import { hostedDirectory } from "./operations-directory.ts"
import { blank, makeDesign, type StudioAccess } from "./studio-project.ts"
import { dutyOf, projectOf, projectionOf } from "./studio-ontology.ts"
import { checkPackPages, compileProject } from "./studio-compile.ts"
import { runScenario, sampleScenario } from "./studio-scenario.ts"
import { openReleases } from "./operations-release.ts"
import { admitWorkPage } from "./work-admission.ts"
import { installedView, projectWidgets } from "./view-access.ts"
import { checkFiles, matchesPageRelease, pageRelease } from "./operations-files.ts"
import { hash, load } from "./screen-admission.ts"
import { sampleAccess, sampleRooms } from "./operations-sample.ts"
import { checkStudioPackage, mergeWaivers, takeWaivers } from "./studio-ui-gates.ts"

declare const samplePlanSource:string
const root = dirname(realpathSync(process.argv[1]!))
const dir = join(root,"definitions")
const assets = join(root,"web")
const print = (value: unknown) => console.log(JSON.stringify(value,null,2))
function usage(mode:string,origin:string|null) {
  if (mode === "service" || origin) return ["bun work.js verify","bun work.js inspect DATA","bun work.js serve DATA"].join("\n")
  return [
    "bun work.js verify",
    "bun work.js demo DATA",
    "bun work.js copy-demo PREVIOUS NEW_DIRECTORY",
    "bun work.js serve DATA",
    "bun work.js inspect DATA",
    "bun work.js preview DATA APP FILE",
    "bun work.js publish DATA APP FILE DIGEST REVISION HASH",
    "bun work.js history DATA",
    "bun work.js preview-rollback DATA REVISION",
    "bun work.js rollback DATA REVISION DIGEST CURRENT_REVISION HASH",
  ].join("\n")
}

type WorkspaceSpec = { id: string; name: string; environmentId: string; practice: boolean; apps: string[]; studio?: StudioAccess }
type Config = { users: OperationsHostUser[]; workspaces: WorkspaceSpec[] }

function sample(adapters:ReturnType<typeof installedAdapters>): Config {
  const members: [string,string,string[]][] = [
    ["sam","Sam",["collector","cashier"]],
    ["kim","Kim",["reviewer","supervisor"]],
  ]
  return {
    users: [...members.map(([id,name,roles]) => ({ id, name,
      workspaceRoles: { practice: roles, connected: roles } })),{id:"alex",name:"Alex",workspaceRoles:{}}],
    workspaces: [
      { id: "practice", name: "Beacon Foods", environmentId: "local", practice: true, apps: adapters.map(a => a.id) },
      { id: "connected", name: "Empty sample", environmentId: "local", practice: false, apps: adapters.map(a => a.id) },
      { id:"team", name:"New company", environmentId:"local", practice:true, apps:[],
        studio:{members:["sam","kim","alex"],authors:["alex"],publishers:["alex"],managers:["alex"]} },
    ],
  }
}

function sampleDirectory(adapters:ReturnType<typeof installedAdapters>,home:string,boot=false) {
  const {users,workspaces}=sample(adapters)
  const planning = join(home,"planning.norn.ts")
  if (boot || existsSync(join(home,"cells","collaboration","workspace.json"))) {
    if (!existsSync(planning)) writeFileSync(planning,samplePlanSource,{flag:"wx",mode:0o600})
    if (!lstatSync(planning).isFile() || readFileSync(planning,"utf8")!==samplePlanSource) throw Error("Sample plan changed")
    for (const user of users) user.workspaceRoles.collaboration = ["planner",user.id==="kim" ? "reviewer" : "collector"]
    workspaces.unshift({id:"collaboration",name:"Team workspace",environmentId:"local",practice:true,apps:["receivables"]})
  }
  return {users,workspaces:workspaces.map(workspace=>({
    ...workspace,...(workspace.id==="collaboration" ? {rooms:sampleRooms} : {}),
    sourcePaths:{...(workspace.id==="collaboration" ? {rooms:join(dir,"studio-ui/exact/rooms.norn.ts"),planning} : {}),...Object.fromEntries(workspace.apps.map(id=>{
      const adapter=adapters.find(app=>app.id===id)!
      return [adapter.namespace,workModule(dir,id,adapter).domainPath]
    }))},
  }))}
}

function accountDirectory(file:string) {
  if (!existsSync(file)) throw Error("Provide the Studio member directory in workspaces.json.")
  const stat=lstatSync(file)
  if (!stat.isFile() || stat.size>1_048_576) throw Error("Expected a small workspace configuration file")
  return hostedDirectory(JSON.parse(readFileSync(file,"utf8")))
}

function source(path: string) {
  const stat = lstatSync(path)
  if (!stat.isFile() || stat.size > 16384) throw Error("Expected a page declaration up to 16 KiB")
  return readFileSync(path,"utf8")
}

async function main(argv: string[]) {
  const { waivers, rest: [command, data, ...args] } = takeWaivers(argv)
  const release = await checkFiles(root)
  if (release.mode === "web") checkStudioPackage(assets,mergeWaivers("uiWaivers" in release ? release.uiWaivers : undefined,waivers))
  if (!command || command === "help" || command === "--help") return console.log(usage(release.mode,release.origin))
  const count = new Map([["demo",0],["copy-demo",1],["serve",0],["inspect",0],["preview",2],["publish",5],
    ["history",0],["preview-rollback",1],["rollback",4]])
  const verify = command === "verify" && data === undefined
  if (!verify && (!data || count.get(command) !== args.length)) throw Error(usage(release.mode,release.origin))
  if (release.mode === "service" && !["verify","inspect","serve"].includes(command))
    throw Error("The API service release supports only verify, inspect and serve")
  const binary = join(root,"bin","norn")
  if (!existsSync(binary) || !lstatSync(binary).isFile()) throw Error("Missing packaged Norn CLI")
  process.env.PATH = dirname(binary) + delimiter + (process.env.PATH ?? "")
  if (nativeCli() !== binary) throw Error("The packaged Norn CLI is not executable")
  const adapters = installedAdapters(dir)
  const policy = load(dir,"pack")
  if (policy.receipt !== release.interface) throw Error("The interface differs from the packaged definition")
  if (verify) {
    if (release.pages.length !== adapters.length) throw Error("Expected an entry for each installed application")
    for (const adapter of adapters) {
      const expected = release.pages.find(page => page.id === adapter.id)
      const admitted = admitWorkPage(dir,adapter)
      if (!expected || !matchesPageRelease(expected,pageRelease(adapter.id,admitted,hash(admitted.projection))))
        throw Error("The installed application differs from the packaged page " + adapter.id)
    }
    const installed = blank()
    for (const pack of checkedStudioPacks(dir)) addPack(installed,pack)
    const target = {id:"local",environmentId:"dev"}
    if (installed.objects.length) {
      const {pages} = compileProject(dir,target,installed,[])
      checkPackPages(dir,installed,pages)
    }
    const app = makeDesign("records","Requests","People","requests")
    const people = [{id:"sam",name:"Sam",roles:["editor"]},{id:"kim",name:"Kim",roles:["reviewer"]}]
    const assignments = people.flatMap(person => person.roles.map(role => ({user:person.id,duty:dutyOf(app,role)})))
    const company = projectOf([app],assignments)
    company.apps.push({...projectionOf(app),id:"decisions",title:"Review requests"})
    const {pages} = compileProject(dir,target,company,people)
    if (pages.length!==2 || pages[0]?.source!==pages[1]?.source)
      throw Error("The two request pages must share one company object.")
    runScenario(app,sampleScenario(app,people),people)
    return print(release)
  }
  if (release.origin && command !== "serve" && command !== "inspect")
    throw Error("Use the signed-in Studio workspace to review and publish app changes.")
  if (command === "serve" && !release.origin) throw Error("Build a signed service release to serve Work under Studio")
  const home = resolve(data!)
  if (home === root || !relative(root,home).startsWith(".." + sep) || home === dirname(home))
    throw Error("Choose a private data directory outside the package")
  if (!existsSync(home)) {
    if (command !== "demo") throw Error("Create the private data directory and provide workspaces.json first")
    mkdirSync(home,{ recursive: true, mode: 0o700 })
  }
  if (realpathSync(home) !== home || !lstatSync(home).isDirectory() || (lstatSync(home).mode & 0o077))
    throw Error("Use a private directory with mode 0700 and no symbolic links")
  const configuration = join(home,"workspaces.json")
  if (!release.origin) {
    const expected = JSON.stringify(sample(adapters),null,2) + "\n"
    if (command === "demo" && !existsSync(configuration)) {
      if (readdirSync(home).length) throw Error("Use an empty directory for the sample")
      writeFileSync(configuration,expected,{ mode: 0o600, flag: "wx" })
      chmodSync(configuration,0o600)
    }
    const stat = lstatSync(configuration)
    if (!stat.isFile() || stat.size !== Buffer.byteLength(expected) || readFileSync(configuration,"utf8") !== expected)
      throw Error("Sample accounts are available only in the original sample workspace")
    if (command === "copy-demo")
      return print(await copyDemo(root,home,resolve(args[0]!),sampleDirectory(adapters,home).workspaces,expected))
  }
  const { users,workspaces } = release.origin ? accountDirectory(configuration) : sampleDirectory(adapters,home,command==="demo")
  if (release.origin && command === "inspect")
    return print({interface:policy.receipt,workspaces:workspaces.map(({id,environmentId,practice})=>({id,environmentId,practice}))})
  const releases = release.origin ? undefined : openReleases(home,dir,adapters)
  const [a,b,c,d,e] = args as [string,string,string,string,string]
  try {
    if (releases && command === "preview") return print(releases.preview(a,source(b)))
    if (releases && command === "publish") return print(releases.publish(a,source(b),c,d,e))
    if (releases && command === "history") return print(releases.history())
    if (releases && command === "preview-rollback") return print(releases.previewRollback(a))
    if (releases && command === "rollback") return print(releases.rollback(a,b,c,d))
    if (releases && command === "inspect") return print({ ...releases.snapshot(), interface: policy.receipt,
      workspaces: workspaces.map(({id,apps,environmentId,practice}) => ({id,apps,environmentId,practice})) })
    const definitions=new Map<string,ReturnType<typeof load>>()
    const views=new Map<string,ReturnType<typeof installedView>["permits"]>()
    const host = await runOperationsHost({
      searchEnabled: process.env.NORN_SEARCH_ENABLED === "true",
      home,...(release.mode === "service" ? {serviceOnly:true} : {assets}),binary,users,workspaces,definitions:dir,revision: releases?.revision ?? (()=>policy.receipt),
      identity: release.origin ? { kind:"studio", origin:release.origin } : { kind:"sample" },
      ...(releases ? {collaboration:true,roomAccess:sampleAccess,pages: (workspaceId:string,roles:readonly string[]) => {
        const workspace = workspaces.find(w => w.id === workspaceId)
        const pages = releases.pages()
        return adapters.filter(a => workspace?.apps.includes(a.id)).map(adapter => {
          const page=pages.find(p=>p.id===adapter.id)!
          return projectWidgets(page,view=>{
            const key=page.definition+"/"+page.source+"/"+view
            const program=definitions.get(page.definition) ?? load(dir,workModule(dir,adapter.id).file)
            if (program.receipt!==page.definition) throw Error("The view definitions changed.")
            definitions.set(page.definition,program)
            const allowed=views.get(key) ?? installedView(program.artifacts,page.source,view,adapter.roles).permits
            views.set(key,allowed)
            return allowed(roles)
          })
        })
      }} : {}),
    })
    console.log((release.mode === "service" ? "Norn Work API · " + release.origin + "/work/api/" :
      "Norn Work · " + (release.origin ? release.origin + "/work/" : host.url)) + " · revision " + host.revision)
    if (release.mode === "service") console.log("Forward /work/api/* to " + host.url + " with the original host and path.")
    else if (release.origin) console.log("Forward /work/ to " + host.url + " with the original host and path.")
    else console.log("Local sample only. Choose Alex to build apps, Sam to enter records or Kim to review.")
    const stopped = Promise.withResolvers<void>()
    for (const signal of ["SIGINT","SIGTERM"] as const) process.once(signal, () => stopped.resolve())
    await stopped.promise
    await host.close()
  } finally { releases?.close() }
}

main(process.argv.slice(2)).catch(error => {
  console.error(error instanceof Error ? error.message : "Could not start Work")
  process.exitCode = 1
})
