#!/usr/bin/env bun
import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  readFileText,
  readStdinText,
  repoRoot,
  runCapture,
  runChecked,
  runCheckedBytes,
  runInheritChecked,
  runMain,
  sha256Bytes,
  writeErrLine,
  writeStderr,
} from "../ci/lib/runtime.ts"

const ZERO = "0000000000000000000000000000000000000000"
const SHARED_PREFIXES = [
  "Cargo.toml",
  "Cargo.lock",
  "rustfmt.toml",
  "clippy.toml",
  "vendor/",
  "third_party/",
  ".cargo/",
] as const

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function parseTomlFile(path: string): Effect.Effect<Record<string, unknown>, AppError> {
  return Effect.flatMap(readFileText(path), text =>
    Effect.try({
      try: () => {
        const parsed = Bun.TOML.parse(text)
        return isRecord(parsed) ? parsed : {}
      },
      catch: cause => new ScriptError({ message: `${path}: ${String(cause)}`, exitCode: 1 }),
    }),
  )
}

function computeClippyScope(root: string, changed: ReadonlySet<string>): Effect.Effect<readonly string[], AppError> {
  return Effect.gen(function* () {
    const manifest = yield* parseTomlFile(join(root, "Cargo.toml"))
    const workspace = isRecord(manifest.workspace) ? manifest.workspace : {}
    const members = Array.isArray(workspace.members)
      ? workspace.members.filter((item): item is string => typeof item === "string")
      : []

    const packages = new Set<string>()
    let everything = false
    for (const path of changed) {
      if (SHARED_PREFIXES.some(prefix => path.startsWith(prefix))) {
        everything = true
      }
      for (const member of members) {
        if (path.startsWith(`${member}/`)) {
          const memberManifest = yield* parseTomlFile(join(root, member, "Cargo.toml"))
          const pkg = isRecord(memberManifest.package) ? memberManifest.package : {}
          if (typeof pkg.name === "string" && pkg.name.length > 0) {
            packages.add(pkg.name)
          }
        }
      }
    }
    if (everything) return ["--workspace"]
    return [...packages].sort().flatMap(name => ["-p", name])
  })
}

function treeSnapshot(root: string): Effect.Effect<string, AppError> {
  return Effect.gen(function* () {
    const diff = yield* runCheckedBytes(["git", "diff", "--binary"], { cwd: root })
    const untracked = yield* runCheckedBytes(["git", "ls-files", "--others", "--exclude-standard"], { cwd: root })
    const combined = new Uint8Array(diff.stdout.length + untracked.stdout.length)
    combined.set(diff.stdout, 0)
    combined.set(untracked.stdout, diff.stdout.length)
    return sha256Bytes(combined)
  })
}

export function main(): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const root = yield* repoRoot()
    const stdinText = yield* readStdinText()
    const changed = new Set<string>()

    for (const rawLine of stdinText.split(/\r?\n/)) {
      const parts = rawLine.trim().split(/\s+/)
      const localSha = parts[1]
      const remoteSha = parts[3]
      if (!localSha || localSha === ZERO) continue
      let base: string
      if (!remoteSha || remoteSha === ZERO) {
        const mb = yield* runCapture(["git", "merge-base", localSha, "origin/main"], { cwd: root })
        if (mb.exitCode === 0 && mb.stdout.trim()) {
          base = mb.stdout.trim()
        } else {
          base = (yield* runChecked(["git", "rev-parse", `${localSha}^`], { cwd: root })).stdout.trim()
        }
      } else {
        base = remoteSha
      }
      const diff = yield* runChecked(["git", "diff", "--name-only", base, localSha], { cwd: root })
      for (const file of diff.stdout.split(/\r?\n/)) {
        const trimmed = file.trim()
        if (trimmed) changed.add(trimmed)
      }
    }

    if (changed.size === 0) return 0

    const scope = yield* computeClippyScope(root, changed)
    const before = yield* treeSnapshot(root)
    yield* runInheritChecked(["cargo", "fmt", "--all"], { cwd: root })
    if (scope.length > 0) {
      yield* runInheritChecked(
        [
          "bun",
          "scripts/ci/task-env.ts",
          "clippy",
          "fix",
          "--fix",
          "--allow-dirty",
          "--allow-staged",
          "--locked",
          ...scope,
          "--all-targets",
        ],
        { cwd: root },
      )
    }
    const after = yield* treeSnapshot(root)
    if (after !== before) {
      yield* writeErrLine(
        "pre-push: cargo fmt or cargo clippy --fix changed the tree; review and commit the changes, then push again",
      )
      const status = yield* runCapture(["git", "status", "--short"], { cwd: root })
      if (status.stdout) yield* writeStderr(status.stdout)
      return 1
    }
    return 0
  })
}

export function runDevPrePushCli(): Promise<void> {
  return Effect.runPromise(runMain(main()))
}

if (import.meta.main) {
  await runDevPrePushCli()
}
