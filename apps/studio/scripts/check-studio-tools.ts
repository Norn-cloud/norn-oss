import assert from "node:assert/strict"
import { spawnSync, type SpawnSyncReturns } from "node:child_process"
import { chmod, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { delimiter, join, resolve } from "node:path"

const checkout = process.env.EXACT_CHECKOUT
if (!checkout) throw Error("Set EXACT_CHECKOUT to the pinned SDK checkout")
const root = await mkdtemp(join(tmpdir(),"studio-cache-test-"))
try {
  const bin = join(root,"bin")
  await mkdir(bin)
  for (const program of ["cargo","rustc","rustup"]) {
    const target = join(bin,program)
    await writeFile(target,"#!/bin/sh\ntouch \"$HOME/unexpected-build\"\nexit 99\n")
    await chmod(target,0o700)
  }
  for (const mode of ["pack","stage","operations","check","proof","release","dev"]) {
    const result: SpawnSyncReturns<string> = spawnSync("bash",[join(import.meta.dir,"exact-studio.sh"),mode],{
      cwd:root,timeout:10000,encoding:"utf8",
      env:{...process.env,PATH:bin+delimiter+process.env.PATH,HOME:root,
        EXACT_CHECKOUT:resolve(checkout),EXACT_STUDIO_PREBUILT_ONLY:"1",EXACT_STUDIO_ORIGIN:"https://studio.example.test",
        EXACT_PREVIEW_HOME:join(root,"preview"),XDG_CACHE_HOME:join(root,"cache")},
    })
    assert.equal(result.status,mode==="dev" ? 2 : 1,result.stderr)
    assert.match(result.stderr,mode==="dev" ? /live design server requires Cargo/ : /Missing or stale contract/)
    assert.equal(await Bun.file(join(root,"unexpected-build")).exists(),false)
  }
  console.log("Seven prebuilt-only entries refused before invoking Rust tools")
} finally {
  await rm(root,{recursive:true,force:true})
}
