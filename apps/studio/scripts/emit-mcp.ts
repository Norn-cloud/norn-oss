import { join, resolve } from "node:path"
import { mkdtempSync, renameSync, rmSync, writeFileSync, mkdirSync } from "node:fs"
import { admitInterface } from "./interface-admission.ts"
import { admission } from "./screen-admission.ts"

export async function emitMcp(output:string, catalog:ReturnType<typeof admitInterface>["remote"]) {
  const parent = resolve(output,"..")
  mkdirSync(parent,{recursive:true})
  const dir = mkdtempSync(join(parent,".studio-mcp-"))
  try {
    const source = join(dir,"index.ts")
    const worker = resolve(import.meta.dir,"../worker/studio-mcp.ts")
    writeFileSync(source,`import { withStudioTools } from ${JSON.stringify(worker)}
const catalog = ${JSON.stringify(catalog)}
export default (host,resolveBoard,executor) => withStudioTools(host,catalog,resolveBoard,executor)
`)
    const result = await Bun.build({entrypoints:[source],target:"browser",outdir:dir,naming:"bridge.js"})
    if (!result.success || result.outputs.length !== 1) throw Error("Failed to package Studio MCP")
    renameSync(join(dir,"bridge.js"),output)
  } finally { rmSync(dir,{recursive:true,force:true}) }
}

if (import.meta.main) {
  const dir = resolve(import.meta.dir,"../exact")
  const policy = admission(dir)
  await emitMcp(resolve(import.meta.dir,"../dist/studio-mcp.js"),admitInterface(dir,policy.limits).remote)
}
