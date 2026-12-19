import { copyDemo } from "./operations-copy.ts"
import { nativeCli } from "./native-cli.ts"
import { chmodSync, existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs"
import { delimiter, dirname, join, relative, resolve, sep } from "node:path"
import { runOperationsHost, type OperationsHostUser } from "./operations-host.ts"
import { makeDesign, studioMembers, type StudioAccess } from "./studio-project.ts"
import { dutyOf, projectOf, projectionOf } from "./studio-ontology.ts"
import { compileProject } from "./studio-compile.ts"
import { runScenario, sampleScenario } from "./studio-scenario.ts"
import { openReleases } from "./operations-release.ts"
import { adapters } from "../exact/operations.ts"
import { admitWorkPage, modules } from "./work-admission.ts"
import { checkFiles } from "./operations-files.ts"
import { hash, load } from "./screen-admission.ts"

const root = dirname(realpathSync(process.argv[1]!))
const dir = join(root,"definitions")
const assets = join(root,"web")
const print = (value: unknown) => console.log(JSON.stringify(value,null,2))
const usage = [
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

type WorkspaceSpec = { id: string; name: string; environmentId: string; practice: boolean; apps: string[]; studio?: StudioAccess }
type Config = { users: OperationsHostUser[]; workspaces: WorkspaceSpec[] }

function sample(): Config {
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

function checkedConfig(file: string) {
  if (!existsSync(file)) throw Error("Provide DATA/workspaces.json with named users, roles and app sources. Use demo for a separate local example.")
  const stat = lstatSync(file)
  if (!stat.isFile() || stat.size > 1048576) throw Error("Expected a small workspace configuration file")
  const config: Config = JSON.parse(readFileSync(file,"utf8"))
  if (!Array.isArray(config.workspaces) || !Array.isArray(config.users) || !config.users.length ||
      !config.workspaces.length || config.workspaces.length > 12) throw Error("Missing users or workspaces")
  const workspaces = config.workspaces.map(({id,name,environmentId,practice,apps,studio}) => {
    if (studio) {
      studioMembers(studio,config.users)
      if (!Array.isArray(apps) || apps.length || config.users.some(u => Object.hasOwn(u.workspaceRoles,id)))
        throw Error("Set up apps and duties in Studio for " + name)
      return {id,name,environmentId,practice,apps,studio,sourcePaths:{} as Record<string,string>}
    }
    if (!Array.isArray(apps) || !apps.length || apps.length !== new Set(apps).size) throw Error("Choose the apps for each workspace")
    const enabled = apps.map(app => {
      const adapter = adapters.find(a => a.id === app)
      if (!adapter || !Object.hasOwn(modules,app)) throw Error("Missing app source")
      return adapter
    })
    for (const user of config.users) {
      const roles = Object.hasOwn(user.workspaceRoles,id) ? user.workspaceRoles[id] : undefined
      if (roles && (!Array.isArray(roles) || !roles.length || !roles.every(role => enabled.some(a => a.roles.includes(role)))))
        throw Error("An assigned role has no matching application in " + name)
      if (roles?.includes("cashier") && roles.includes("supervisor"))
        throw Error("Assign cashier and supervisor to different people in " + name)
    }
    for (const app of enabled) {
      const identities = app.roles.map(role => config.users.filter(user => Object.hasOwn(user.workspaceRoles,id) && user.workspaceRoles[id]?.includes(role)).map(u => u.id))
      if (identities.some(group => !group.length) || new Set(identities.flat()).size < 2)
        throw Error(name + " needs separate users with these roles — " + app.roles.join(", "))
    }
    const sourcePaths = Object.fromEntries(enabled.map(a => [a.namespace,join(dir,modules[a.id]!.file + ".norn.ts")]))
    return { id,name,environmentId,practice,apps,sourcePaths }
  })
  return { users: config.users,workspaces }
}

function source(path: string) {
  const stat = lstatSync(path)
  if (!stat.isFile() || stat.size > 16384) throw Error("Expected a page declaration up to 16 KiB")
  return readFileSync(path,"utf8")
}

async function main([command, data, ...args]: string[]) {
  if (!command || command === "help" || command === "--help") return console.log(usage)
  const count = new Map([["demo",0],["copy-demo",1],["serve",0],["inspect",0],["preview",2],["publish",5],
    ["history",0],["preview-rollback",1],["rollback",4]])
  const verify = command === "verify" && data === undefined
  if (!verify && (!data || count.get(command) !== args.length)) throw Error(usage)
  const release = await checkFiles(root)
  const binary = join(root,"bin","norn")
  if (!existsSync(binary) || !lstatSync(binary).isFile()) throw Error("Missing packaged Norn CLI")
  process.env.PATH = dirname(binary) + delimiter + (process.env.PATH ?? "")
  if (nativeCli() !== binary) throw Error("The packaged Norn CLI is not executable")
  const policy = load(dir,"pack")
  if (policy.receipt !== release.interface) throw Error("The interface differs from the packaged definition")
  if (verify) {
    if (release.pages.length !== adapters.length) throw Error("Expected an entry for each installed application")
    for (const adapter of adapters) {
      const expected = release.pages.find(page => page.id === adapter.id)
      const { projection } = admitWorkPage(dir,adapter)
      if (!expected || expected.definition !== projection.definition || expected.content !== hash(projection))
        throw Error("The installed application differs from the packaged page " + adapter.id)
    }
    const app = makeDesign("records","Requests","People","requests")
    const people = [{id:"sam",name:"Sam",roles:["editor"]},{id:"kim",name:"Kim",roles:["reviewer"]}]
    const assignments = people.flatMap(person => person.roles.map(role => ({user:person.id,duty:dutyOf(app,role)})))
    const company = projectOf([app],assignments)
    company.apps.push({...projectionOf(app),id:"decisions",title:"Review requests"})
    const {pages} = compileProject(dir,{id:"local",environmentId:"dev"},company,people)
    if (pages.length!==2 || pages[0]?.source!==pages[1]?.source)
      throw Error("The two request pages must share one company object.")
    runScenario(app,sampleScenario(app,people),people)
    return print(release)
  }
  const localSample = command === "demo" || command === "copy-demo"
  if (localSample && release.origin) throw Error("A Studio installation cannot run sample accounts")
  if (command === "serve" && !release.origin) throw Error("Build with EXACT_STUDIO_ORIGIN to serve Work under Studio")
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
  if (localSample) {
    const expected = JSON.stringify(sample(),null,2) + "\n"
    if (command === "demo" && !existsSync(configuration)) {
      if (readdirSync(home).length) throw Error("Use an empty directory for the sample")
      writeFileSync(configuration,expected,{ mode: 0o600, flag: "wx" })
      chmodSync(configuration,0o600)
    }
    const stat = lstatSync(configuration)
    if (!stat.isFile() || stat.size !== Buffer.byteLength(expected) || readFileSync(configuration,"utf8") !== expected)
      throw Error("Sample accounts are available only in the original sample workspace")
    if (command === "copy-demo")
      return print(await copyDemo(root,home,resolve(args[0]!),checkedConfig(configuration).workspaces,expected))
  }
  const { users,workspaces } = checkedConfig(configuration)
  const releases = openReleases(home,dir,adapters)
  const [a,b,c,d,e] = args as [string,string,string,string,string]
  try {
    if (command === "preview") return print(releases.preview(a,source(b)))
    if (command === "publish") return print(releases.publish(a,source(b),c,d,e))
    if (command === "history") return print(releases.history())
    if (command === "preview-rollback") return print(releases.previewRollback(a))
    if (command === "rollback") return print(releases.rollback(a,b,c,d))
    if (command === "inspect") return print({ ...releases.snapshot(), interface: policy.receipt,
      workspaces: workspaces.map(({id,apps,environmentId,practice}) => ({id,apps,environmentId,practice})) })
    const host = await runOperationsHost({
      home,assets,binary,users,workspaces,definitions:dir,revision: releases.revision,
      identity: release.origin ? { kind:"studio", origin:release.origin } : { kind:"sample" },
      pages: workspaceId => {
        const workspace = workspaces.find(w => w.id === workspaceId)
        const pages = releases.pages()
        return adapters.filter(a => workspace?.apps.includes(a.id)).map(a => pages.find(p => p.id === a.id)!)
      },
    })
    console.log("Norn Work · " + (release.origin ? release.origin + "/work/" : host.url) + " · revision " + host.revision)
    if (release.origin) console.log("Forward /work/ to " + host.url + " with the original host and path.")
    else console.log("Local sample only. Choose Alex to build apps, Sam to enter records or Kim to review.")
    const stopped = Promise.withResolvers<void>()
    for (const signal of ["SIGINT","SIGTERM"] as const) process.once(signal, () => stopped.resolve())
    await stopped.promise
    await host.close()
  } finally { releases.close() }
}

main(process.argv.slice(2)).catch(error => {
  console.error(error instanceof Error ? error.message : "Could not start Work")
  process.exitCode = 1
})
