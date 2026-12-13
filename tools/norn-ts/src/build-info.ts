import { Data, Effect, Schema } from "effect"
import { existsSync, readFileSync } from "./file-system.ts"
import { join } from "node:path"
import { TOOL_ROOT } from "./profile.ts"

/** One prebuilt dev host of a release: where to get it and what it must hash to. */
export interface HostAsset {
  /** Where the tarball channel publishes it; absent on the registry channel, which installs it as a package. */
  readonly url?: string
  readonly sha256: string
  readonly size: number
}

export interface BuildInfo {
  readonly version: string
  /** The commit the package was built from. */
  readonly commit: string
  /** The Rust toolchain the dev host was built with, for building it from source. */
  readonly toolchain: string
  /** What a new project depends on: package name to version or tarball URL. */
  readonly packages: Readonly<Record<string, string>>
  /** Prebuilt dev hosts by `<platform>-<arch>` (`linux-x64`). */
  readonly hosts: Readonly<Record<string, HostAsset>>
}

const manifest = Schema.Struct({
  version: Schema.NonEmptyString,
  commit: Schema.NonEmptyString,
  toolchain: Schema.NonEmptyString,
  packages: Schema.Record(Schema.String, Schema.NonEmptyString),
  hosts: Schema.Record(Schema.String, Schema.Struct({
    url: Schema.optional(Schema.NonEmptyString),
    sha256: Schema.String.check(Schema.isPattern(/^[0-9a-f]{64}$/)),
    size: Schema.Number.check(Schema.makeFilter(Number.isInteger)),
  })),
})

class InvalidBuildInfo extends Data.TaggedError("InvalidBuildInfo") {
  override get message() { return "generated/build.json is not a build manifest" }
}

export function parseBuildInfo(value: unknown): BuildInfo {
  return Effect.runSync(Effect.as(
    Effect.mapError(Schema.decodeUnknownEffect(manifest)(value), () => new InvalidBuildInfo()),
    value as BuildInfo,
  ))
}

/** The build manifest of this package, or undefined in a repository checkout. */
export function buildInfo(root: string = TOOL_ROOT): BuildInfo | undefined {
  const path = join(root, "generated", "build.json")
  return existsSync(path) ? parseBuildInfo(JSON.parse(readFileSync(path, "utf8"))) : undefined
}

/** `norn --version`: the released version and commit, or the checkout's version. */
export function versionLine(root: string = TOOL_ROOT): string {
  const build = buildInfo(root)
  if (build) return `norn ${build.version} (${build.commit.slice(0, 12)})`
  const manifest = JSON.parse(readFileSync(join(root, "package.json"), "utf8")) as { version?: string }
  return `norn ${manifest.version ?? "0.0.0"} (checkout)`
}
