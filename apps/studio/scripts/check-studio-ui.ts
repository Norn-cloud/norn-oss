import { resolve } from "node:path"
import { checkStudioPackage, checkStudioSources, takeWaivers } from "./studio-ui-gates.ts"

const { waivers, rest } = takeWaivers(import.meta.main ? process.argv.slice(2) : [])
const [web, extra] = rest
if (extra || web?.startsWith("-")) throw Error("Usage: bun scripts/check-studio-ui.ts [WEB_DIRECTORY] [--allow-unverified-ui-tokens] [--allow-omitted-studio-surfaces[=ID,ID]]")
try {
  await checkStudioSources(resolve(import.meta.dir, ".."), waivers)
  if (web) checkStudioPackage(resolve(web), waivers)
  console.log(`Studio tokens and native surfaces passed for the sources${web ? " and the compiled workspace" : ""}`)
} catch (error) {
  console.error(error instanceof Error ? error.message : error)
  process.exitCode = 1
}
