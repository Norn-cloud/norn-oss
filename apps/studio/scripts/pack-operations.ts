import { nativeCli } from "./native-cli.ts"
import { chmodSync, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, renameSync, rmSync, writeFileSync } from "node:fs"
import { basename, dirname, join, resolve } from "node:path"
import { checkFiles, fileHash, isBareServiceOrigin } from "./operations-files.ts"
import { adapters } from "../exact/operations.ts"
import { admitWorkPage } from "./work-admission.ts"
import { hash, load } from "./screen-admission.ts"
import { checkPackProject, packIds } from "./work-sources.ts"

const args = process.argv.slice(2)
const service = args[0] === "--service"
const origin = service ? args[1] : undefined
const web = service ? undefined : args[0]
const output = service ? args[2] : args[1]
if (args.length !== (service ? 3 : 2) || !output || (!service && (!web || !process.env.EXACT_CHECKOUT)) ||
    (service && !isBareServiceOrigin(origin)))
  throw Error("Use --service https://account.example OUTPUT or set EXACT_CHECKOUT and pass WEB_DIRECTORY OUTPUT")
const app = resolve(import.meta.dir,"..")
const repo = resolve(app,"../..")
const bundleDir = resolve(output)
const parent = dirname(bundleDir)
mkdirSync(parent,{recursive:true})
const stage = mkdtempSync(join(parent,".operations-"))
const files: string[] = []
function copy(from: string, to: string) {
  if (!lstatSync(from).isFile()) throw Error("Expected a regular release file")
  const target = join(stage,to)
  mkdirSync(dirname(target),{recursive:true})
  copyFileSync(from,target)
  files.push(to)
}
function assets(base: string, prefix: string) {
  for (const entry of readdirSync(base,{ withFileTypes:true })) {
    if (entry.name.startsWith(".")) continue
    const path = join(base,entry.name)
    if (entry.isDirectory()) assets(path,prefix + entry.name + "/")
    else copy(path,prefix + entry.name)
  }
}
try {
  if (!service) {
    if (!lstatSync(join(web!,"index.html")).isFile()) throw Error("Missing packaged client")
    assets(web!,"web/")
  }
  const definitions = join(stage,"definitions")
  copy(join(app,"norn.json"),"norn.json")
  for (const id of packIds(join(app,"exact"))) {
    const source=checkPackProject(join(app,"exact"),id)
    for (const name of ["norn.json","studio.json"]) copy(join(source,name),"packs/"+id+"/"+name)
    for (const folder of ["src","exact","scenarios"]) {
      if (!existsSync(join(source,folder))) continue
      for (const name of readdirSync(join(source,folder)))
        copy(join(source,folder,name),"packs/"+id+"/"+folder+"/"+name)
    }
  }
  const pack = join(repo,"packs","studio-ui")
  copy(join(pack,"norn.json"),"definitions/studio-ui/norn.json")
  for (const name of readdirSync(join(pack,"exact")).filter(name => name.endsWith(".norn.ts")))
    copy(join(pack,"exact",name),"definitions/studio-ui/exact/" + name)
  const policy = load(definitions,"pack")
  const pages = adapters.map(adapter => {
    const {projection,receipt} = admitWorkPage(definitions,adapter)
    return { id: adapter.id, definition: projection.definition, content: hash(projection), receipt }
  })
  const build = await Bun.build({ entrypoints:[join(import.meta.dir,"operations-cli.ts")], target:"bun", minify:true,
    define: { __dirname:"import.meta.dir", __filename:"import.meta.path" } })
  if (!build.success || build.outputs.length !== 1) throw Error("Work launcher failed to bundle. " + build.logs.join("\n"))
  if ((await build.outputs[0]!.text()).includes(repo + "/")) throw Error("The launcher contains a build checkout path")
  await Bun.write(join(stage,"work.js"),build.outputs[0]!)
  files.push("work.js")
  copy(nativeCli(),"bin/norn")
  chmodSync(join(stage,"bin/norn"),0o755)
  copy(join(repo,"LICENSE"),"LICENSE")
  copy(join(repo,"NOTICE"),"NOTICE")
  copy(join(app,"WORK.md"),"README.md")
  copy(join(app,"WORK-HOST.md"),"WORK-HOST.md")
  if (!service) for (const name of ["LICENSE","NOTICE"])
    copy(join(process.env.EXACT_CHECKOUT!,name),"licenses/exact-"+name)
  for (const name of ["LICENSE.txt","ThirdPartyNoticeText.txt"])
    copy(join(app,"node_modules/typescript",name),"licenses/typescript-"+name)
  copy(join(app,"node_modules/effect/LICENSE"),"licenses/effect-LICENSE")
  if (!service) {
    const { csvHeader, sampleControl, sampleCredit, sampleOrder, sampleReport } = await import("../exact/receivables-import.ts")
    const samples = {
      "orders.csv":[sampleOrder,sampleControl],
      "buyer-report.csv":[sampleReport],
      "statement.csv":[sampleCredit],
      "statement-v2.csv":[sampleCredit.replace(",Statement,1,",",Statement,2,")],
      "report-to-correct.csv":[sampleReport.replace("ORD-1045","ORD-1054")],
      "template.csv":[],
    }
    mkdirSync(join(stage,"examples"))
    for (const [name,rows] of Object.entries(samples)) {
      const file = "examples/" + name
      writeFileSync(join(stage,file),[csvHeader,...rows,""].join("\n"))
      files.push(file)
    }
  }
  const hashes: Record<string,string> = {}
  for (const file of files.sort()) hashes[file] = await fileHash(join(stage,file))
  const release = { version:1, ...(service ? {mode:"service",origin,nativeCli:{path:"bin/norn",sha256:hashes["bin/norn"]}} : {}),
    platform:process.platform, arch:process.arch, interface:policy.receipt, pages, hashes }
  writeFileSync(join(stage,"release.json"),JSON.stringify(release,null,2) + "\n")
  const home = mkdtempSync(join(parent,".operations-check-"))
  try {
    const result = Bun.spawnSync([process.execPath, join(stage,"work.js"), "verify"], {
      cwd: stage, env: { HOME:home, TMPDIR:home, PATH:home }, timeout:60_000,
    })
    if (result.exitCode !== 0)
      throw Error("The packaged app failed independent verification. " + result.stderr.toString().trim().slice(-800))
  } finally { rmSync(home,{recursive:true,force:true}) }
  if (existsSync(bundleDir)) {
    if (!lstatSync(bundleDir).isDirectory()) throw Error("Choose an empty destination or an existing Work release")
    if (readdirSync(bundleDir).length) await checkFiles(bundleDir)
    const backup = join(parent,"." + basename(bundleDir) + "-previous-" + process.pid)
    if (existsSync(backup)) throw Error("A previous release is still being promoted")
    renameSync(bundleDir,backup)
    try { renameSync(stage,bundleDir) }
    catch (error) { renameSync(backup,bundleDir); throw error }
    rmSync(backup,{recursive:true,force:true})
  } else renameSync(stage,bundleDir)
  console.log("Packaged Norn Work in " + bundleDir)
} finally { rmSync(stage,{recursive:true,force:true}) }
