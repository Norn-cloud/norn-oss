/**
 * Registry modules that left `registry/core` keep the envelope provenance
 * their shipped artifacts were admitted with (#2041): retained receipts and
 * proof approvals commit to those bytes, so the artifacts must not change
 * when only the file moves. Keyed by repository-relative module path.
 */
export interface RetainedHome {
  readonly sourcePath: string
  readonly registryPackagePath: string
}

export const RETAINED_HOMES: ReadonlyMap<string, RetainedHome> = new Map([
  ["registry/packs/rea/rea.ts", { sourcePath: "registry/core/src/rea.ts", registryPackagePath: "registry/core" }],
])
