import { copyFileSync, cpSync, lstatSync, mkdtempSync, realpathSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import * as Schema from "effect/Schema"
import { uiPack } from "./screen-admission.ts"
import { studioPacks } from "./studio-packs.ts"
import { checkPackProject, packIds, packPath } from "./work-sources.ts"

const admitted=Schema.is(Schema.Struct({admitted:Schema.Literal(true),receiptSha256:Schema.String}))

export function hostedProject(home:string,definitions:string,binary:string) {
  const project=join(home,"project")
  const stat=lstatSync(project,{throwIfNoEntry:false})
  if (!stat) return
  if (!stat.isDirectory() || realpathSync(project)!==project) throw Error("Use a local Norn project directory.")
  const source=join(project,"definitions")
  const ids=packIds(source)
  const snapshot=mkdtempSync(join(tmpdir(),"norn-work-project-"))
  const dir=join(snapshot,"definitions")
  const close=()=>rmSync(snapshot,{recursive:true,force:true})
  try {
    copyFileSync(join(project,"norn.json"),join(snapshot,"norn.json"))
    for (const id of ids) cpSync(checkPackProject(source,id),packPath(dir,id),{recursive:true})
    cpSync(uiPack(definitions),uiPack(dir),{recursive:true})
    studioPacks(dir)
    const result=Bun.spawnSync([binary,"check","--source",".","--foundation","--strict-anchoring",
      "--forbid-structural-duplicates","--format","compact"],{cwd:project,timeout:20_000})
    if (result.exitCode!==0 || !admitted(JSON.parse(result.stdout.toString())))
      throw Error("Check the installed Norn project before loading it in Studio.")
    return {dir,close}
  } catch (error) {
    close()
    throw error
  }
}
