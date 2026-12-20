import { cpSync, lstatSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import * as Schema from "effect/Schema"
import { uiPack } from "./screen-admission.ts"
import { installedReports } from "./installed-reports.ts"
import { studioPacks } from "./studio-packs.ts"
import { catalogManifest, checkPackProject, checkViewProject, packIds, packPath, viewPackIds } from "./work-sources.ts"

const admitted=Schema.is(Schema.Struct({admitted:Schema.Literal(true),receiptSha256:Schema.String}))

function checkProject(cwd:string,binary:string) {
  const result=Bun.spawnSync([binary,"check","--source",".","--foundation","--strict-anchoring",
    "--forbid-structural-duplicates","--format","compact"],{cwd,timeout:20_000})
  if (result.exitCode!==0 || !admitted(JSON.parse(result.stdout.toString())))
    throw Error("Check the installed Norn project before loading it in Studio.")
}

export function copyCatalog(project:string,snapshot:string,binary:string) {
  checkProject(project,binary)
  const source=join(project,"definitions")
  const dir=join(snapshot,"definitions")
  const manifest=catalogManifest(source)
  writeFileSync(join(snapshot,"norn.json"),JSON.stringify(manifest,null,2)+"\n",{flag:"wx",mode:0o600})
  const copy={recursive:true,errorOnExist:true,force:false}
  for (const id of viewPackIds(source)) cpSync(checkViewProject(source,id),join(snapshot,"packs",id),copy)
  for (const id of packIds(source)) cpSync(checkPackProject(source,id),packPath(dir,id),copy)
  const apps=studioPacks(dir).flatMap(pack=>pack.apps.flatMap(app=>[app,...(app.surfaces ?? [])]))
  installedReports(dir)?.checkWork(apps)
  checkProject(snapshot,binary)
}

export function hostedProject(home:string,definitions:string,binary:string) {
  const project=join(home,"project")
  const stat=lstatSync(project,{throwIfNoEntry:false})
  if (!stat) return
  if (!stat.isDirectory() || realpathSync(project)!==project) throw Error("Use a local Norn project directory.")
  const snapshot=mkdtempSync(join(tmpdir(),"norn-work-project-"))
  const dir=join(snapshot,"definitions")
  const close=()=>rmSync(snapshot,{recursive:true,force:true})
  try {
    copyCatalog(project,snapshot,binary)
    cpSync(uiPack(definitions),uiPack(dir),{recursive:true})
    return {dir,close}
  } catch (error) {
    close()
    throw error
  }
}
