import { Database } from "bun:sqlite"
import { constants, copyFileSync, lstatSync, mkdirSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs"
import { dirname, join, relative, sep } from "node:path"
import { nativeCli } from "./native-cli.ts"
import { fileHash } from "./operations-files.ts"
import { workspaceBinding, type OperationsWorkspace } from "./operations-host.ts"

function regular(path:string) {
  if (realpathSync(path)!==path || !lstatSync(path).isFile()) throw Error("Use regular sample files without symbolic links")
  return path
}

function definitions(path:string,workspace:OperationsWorkspace) {
  const result=Bun.spawnSync([nativeCli(),"compile",path,"--no-cache","--org",workspace.id,"--env",workspace.environmentId],{timeout:10000})
  if (result.exitCode!==0 || !result.stdout.length) throw Error("Could not compile the sample definitions")
  const artifacts=JSON.parse(result.stdout.toString())
  if (!Array.isArray(artifacts) || !artifacts.length) throw Error("Empty sample definitions")
  return result.stdout
}

function closed(path:string) {
  for (const suffix of ["-wal","-journal","-shm"]) {
    const stat=lstatSync(path+suffix,{throwIfNoEntry:false})
    if (stat && (!stat.isFile() || (suffix!=="-shm" && stat.size))) throw Error("Stop the previous sample and close its databases before copying")
  }
}

async function copyDatabases(home:string,target:string,files:string[]) {
  const sources=files.map(file=>regular(join(home,file)))
  const hashes=await Promise.all(sources.map(fileHash))
  const locked:Database[]=[]
  try {
    for (const path of sources) {
      closed(path)
      const db=new Database(path,{readwrite:true})
      locked.push(db)
      try {
        db.exec("PRAGMA busy_timeout=0; PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE;")
      } catch {
        throw Error("Stop the previous sample and close its databases before copying")
      }
    }
    for (const [index,file] of files.entries()) {
      const dest=join(target,file)
      writeFileSync(dest,locked[index]!.serialize(),{mode:0o600,flag:"wx"})
      if (hashes[index]!==await fileHash(dest)) throw Error("The sample changed while copying")
    }
  } finally {
    for (const db of locked) db.close()
  }
}

export async function copyDemo(root:string,home:string,target:string,workspaces:OperationsWorkspace[],configuration:string) {
  if (![root,home].every(from=>relative(from,target).startsWith(".."+sep)) || realpathSync(dirname(target))!==dirname(target))
    throw Error("Choose a new directory outside the package and previous sample")
  const databases=["operations-releases.sqlite"]
  if (workspaces.some(workspace=>workspace.id==="collaboration" && workspace.rooms))
    databases.push("collaboration.sqlite","room-pins.sqlite")
  const sources=new Map<string,string>()
  const directory=(path:string)=>mkdirSync(join(target,path),{recursive:true,mode:0o700})
  mkdirSync(target,{mode:0o700})
  try {
    for (const workspace of workspaces) {
      const cell=join("cells",workspace.id)
      const marker=join(cell,"workspace.json")
      const binding=workspaceBinding(workspace,"sample")
      if (readFileSync(regular(join(home,marker)),"utf8")!==binding) throw Error("Expected an original local sample cell")
      const path=join(cell,"sources")
      const old=join(home,path), next=join(target,path)
      if (realpathSync(old)!==old) throw Error("Unexpected sample source directory")
      const files=new Set(readdirSync(old))
      directory(path)
      writeFileSync(join(target,marker),binding,{mode:0o600,flag:"wx"})
      for (const [namespace,file] of Object.entries(workspace.sourcePaths)) {
        const name=namespace+".norn.ts"
        if (!files.delete(name)) throw Error("Missing sample source")
        regular(join(old,name))
        copyFileSync(regular(file),join(next,name),constants.COPYFILE_EXCL)
      }
      if (files.size) throw Error("Unexpected sample source")
      if (!workspace.studio) {
        const expected=definitions(next,workspace)
        if (!definitions(old,workspace).equals(expected)) throw Error("The sample definitions changed. A domain migration is required.")
        sources.set(workspace.id,"matched")
      } else databases.push(join(cell,"studio.sqlite"))
      databases.push(join(cell,"cell.db"))
    }
    await copyDatabases(home,target,databases)
    writeFileSync(join(target,"workspaces.json"),configuration,{mode:0o600,flag:"wx"})
    return {directory:target,databases:databases.length,definitions:Object.fromEntries(sources)}
  } catch (error) {
    rmSync(target,{recursive:true,force:true})
    throw error
  }
}
