import assert from "node:assert/strict"
import { spawnSync, type SpawnSyncReturns } from "node:child_process"
import { chmod, copyFile, link, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { delimiter, join, resolve } from "node:path"

const checkout = process.env.EXACT_CHECKOUT
if (!checkout) throw Error("Set EXACT_CHECKOUT to the pinned SDK checkout")
const root = await mkdtemp(join(tmpdir(),"studio-cache-test-"))
try {
  const bin = join(root,"bin")
  await mkdir(bin)
  const marker = join(root,"unexpected-build")
  const env = {...process.env,PATH:bin+delimiter+process.env.PATH,HOME:root,
    STUDIO_BUILD_MARKER:marker,EXACT_CHECKOUT:resolve(checkout),EXACT_STUDIO_PREBUILT_ONLY:"1",
    EXACT_STUDIO_ORIGIN:"https://studio.example.test",EXACT_PREVIEW_HOME:join(root,"preview"),
    XDG_CACHE_HOME:join(root,"cache")}
  for (const program of ["cargo","rustc","rustup"]) {
    const target = join(bin,program)
    await writeFile(target,"#!/bin/sh\ntouch \"$STUDIO_BUILD_MARKER\"\nexit 99\n")
    await chmod(target,0o700)
  }
  function run(mode:string):SpawnSyncReturns<string> {
    return spawnSync("bash",[join(import.meta.dir,"exact-studio.sh"),mode],{
      cwd:root,timeout:120000,encoding:"utf8",env,
    })
  }
  for (const mode of ["pack","stage","operations","check","proof","release","dev"]) {
    const result = run(mode)
    assert.equal(result.status,mode==="dev" ? 2 : 1,result.stderr)
    assert.match(result.stderr,mode==="dev" ? /live design server requires Cargo/ : /Missing or stale contract/)
    assert.equal(await Bun.file(marker).exists(),false)
  }
  console.log("Seven prebuilt-only entries refused before invoking Rust tools")
  const set = process.argv[2]
  if (set) {
    const manifest = JSON.parse(await readFile(join(set,"manifest.json"),"utf8"))
    assert.match(manifest.triple,/^[A-Za-z0-9_-]+$/)
    const cache = join(root,".cache","exact","tools",manifest.triple)
    const current = join(cache,"current")
    const other = join(cache,"other")
    await mkdir(other,{recursive:true})
    await mkdir(current)
    await writeFile(join(other,"manifest.json"),JSON.stringify({...manifest,commit:"0".repeat(40),built:manifest.built+1}))
    await writeFile(join(current,"manifest.json"),JSON.stringify(manifest))
    for (const name of ["contract","exact-web-js","exact-filesystem","markdown.wasm","motion.wasm","markup-editor.wasm","textflow.wasm"]) {
      const file = join(current,name)
      await link(join(set,name),file).catch((error: NodeJS.ErrnoException)=>{
        if (error.code !== "EXDEV") throw error
        return copyFile(join(set,name),file)
      })
      await link(file,join(other,name))
    }
    let path = ""
    for (const attempt of ["fresh","warm"]) {
      const result = run("stage")
      assert.equal(await Bun.file(marker).exists(),false,attempt)
      assert.equal(result.status,0,result.stderr)
      const app = result.stdout.trim().split("\n").at(-1)
      assert.ok(app && app.startsWith(env.XDG_CACHE_HOME+"/"))
      if (path) assert.equal(app,path)
      path = app
      assert.equal(await Bun.file(join(app,"app.contract")).exists(),true)
    }
    await rm(join(current,"textflow.wasm"))
    const incomplete = run("stage")
    assert.equal(incomplete.status,1,incomplete.stderr)
    assert.match(incomplete.stderr,/Missing or stale textflow.wasm/)
    assert.equal(await Bun.file(marker).exists(),false)
    console.log("Fresh and warm staging selected the pinned set and rejected mixed products")
  }
} finally {
  await rm(root,{recursive:true,force:true})
}
