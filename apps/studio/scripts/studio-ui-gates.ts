import forma from "../exact/app.forma" with { type: "text" }
import policy from "../ui-policy.json"
import runtime from "../ui-runtime.json"
import { nativeSurfaceIds, type NativeSurfaceId } from "../exact/studio-native-surfaces.ts"
import { admitSurfaces, checkNativePlan, checkNativeSources, omittedSurfaces, readStudioSources, surfaceWaiver } from "./studio-native-gate.ts"
import { admitTokens, checkAuthored, checkPackaged, parseForma, tokenWaiver, type TokenRules } from "./studio-ui-tokens.ts"

export type UiWaivers = { allowUnverifiedUiTokens?: boolean, allowOmittedStudioSurfaces?: NativeSurfaceId[] }
export const studioTokenRules: TokenRules = { forma: parseForma(forma), runtime, images: policy }

export function takeWaivers(argv: readonly string[]): { waivers: UiWaivers, rest: string[] } {
  const waivers: UiWaivers = {}
  const rest = argv.filter(arg => {
    if (arg === tokenWaiver) { waivers.allowUnverifiedUiTokens = true; return false }
    if (arg !== surfaceWaiver && !arg.startsWith(surfaceWaiver + "=")) return true
    waivers.allowOmittedStudioSurfaces = [...new Set([...waivers.allowOmittedStudioSurfaces ?? [], ...(arg === surfaceWaiver ? nativeSurfaceIds : omittedSurfaces(arg.slice(surfaceWaiver.length + 1)))])]
    return false
  })
  return { waivers, rest }
}

export function mergeWaivers(...all: (UiWaivers | undefined)[]): UiWaivers {
  const surfaces = [...new Set(all.flatMap(waivers => waivers?.allowOmittedStudioSurfaces ?? []))]
  return {
    ...(all.some(waivers => waivers?.allowUnverifiedUiTokens) ? { allowUnverifiedUiTokens: true } : {}),
    ...(surfaces.length ? { allowOmittedStudioSurfaces: surfaces } : {}),
  }
}

function admitAll(...checks: (() => void)[]) {
  const refused = checks.flatMap(check => {
    try { check(); return [] } catch (error) { return [error instanceof Error ? error.message : String(error)] }
  })
  if (refused.length) throw Error(refused.join("\n\n"))
}

export async function checkStudioSources(root: string, waivers: UiWaivers = {}) {
  const sources = await readStudioSources(root)
  admitAll(() => admitTokens(checkAuthored(root, studioTokenRules), waivers.allowUnverifiedUiTokens),
    () => admitSurfaces(checkNativeSources(sources), waivers.allowOmittedStudioSurfaces))
}

export function checkStudioPackage(web: string, waivers: UiWaivers = {}) {
  admitAll(() => admitTokens(checkPackaged(web, studioTokenRules), waivers.allowUnverifiedUiTokens),
    () => admitSurfaces(checkNativePlan(web), waivers.allowOmittedStudioSurfaces))
}
