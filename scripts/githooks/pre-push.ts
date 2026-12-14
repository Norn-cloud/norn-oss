#!/usr/bin/env bun
import { isAbsolute, join } from "node:path"
import {
  type AppError,
  Effect,
  type EnvMap,
  ScriptError,
  currentEnv,
  currentProcess,
  ensureDir,
  isExecutableFile,
  lstatSync,
  readStdinText,
  repoRoot,
  runCapture,
  runChecked,
  runInherit,
  runMain,
  which,
  withTempDir,
  writeErrLine,
  writeStderr,
} from "../ci/lib/runtime.ts"

function resolveGateBinary(root: string, env: EnvMap): Effect.Effect<string, ScriptError> {
  return Effect.suspend(() => {
    let bin = ""
    if (env.NORN_GATE_BIN) {
      bin = env.NORN_GATE_BIN
    } else if (isExecutableFile(join(root, "crates/norn-skeleton-guard/target/release/norn-gate"))) {
      bin = join(root, "crates/norn-skeleton-guard/target/release/norn-gate")
    } else if (isExecutableFile(join(root, "target/release/norn-gate"))) {
      bin = join(root, "target/release/norn-gate")
    } else {
      bin = which("norn-gate", env) ?? ""
    }
    if (!bin) {
      return Effect.fail(new ScriptError({ message: "pre-push: build or install norn-gate first", exitCode: 2 }))
    }
    const resolved = isAbsolute(bin) ? bin : join(root, bin)
    if (!isExecutableFile(resolved)) {
      return Effect.fail(new ScriptError({ message: "pre-push: build or install norn-gate first", exitCode: 2 }))
    }
    return Effect.succeed(resolved)
  })
}

function removeWorktreeIfPresent(root: string, treeDir: string, env: EnvMap): Effect.Effect<void> {
  return Effect.gen(function* () {
    if (lstatSync(join(treeDir, ".git"), { throwIfNoEntry: false }) !== undefined) {
      yield* Effect.ignore(runCapture(["git", "-C", root, "worktree", "remove", "--force", treeDir], { env }))
    }
  })
}

interface CandidateContext {
  readonly root: string
  readonly bin: string
  readonly base: string
  readonly pin: string
  readonly partners: readonly string[]
  readonly tmp: string
  readonly cleanEnv: EnvMap
}

function checkCandidate(oid: string, ctx: CandidateContext): Effect.Effect<number, AppError> {
  const { root, bin, base, pin, partners, tmp, cleanEnv } = ctx
  const treeDir = join(tmp, "tree")
  return Effect.gen(function* () {
    const refs = [oid, ...partners]
    const heads: string[] = []
    for (const ref of refs) {
      const rev = yield* runChecked(["git", "rev-parse", "--verify", "--end-of-options", `${ref}^{commit}`], {
        cwd: root,
        env: cleanEnv,
      })
      heads.push(rev.stdout.trim())
    }

    // Pairwise conflicts are diagnostic. Only the ordered merge determines
    // whether an earlier resolution already handled a conflicting pair.
    let candidate = pin
    for (let index = 0; index < heads.length; index += 1) {
      const head = heads[index]!
      const ref = refs[index]!
      yield* writeErrLine(`pre-push: checking ${ref} (${head}) against ${candidate}`)
      const headIsAncestor = yield* runCapture(["git", "merge-base", "--is-ancestor", head, candidate], {
        cwd: root,
        env: cleanEnv,
      })
      if (headIsAncestor.exitCode === 0) {
        continue
      }
      const candIsAncestor = yield* runCapture(["git", "merge-base", "--is-ancestor", candidate, head], {
        cwd: root,
        env: cleanEnv,
      })
      if (candIsAncestor.exitCode === 0) {
        candidate = head
        continue
      }
      const merge = yield* runCapture(["git", "merge-tree", "--write-tree", candidate, head], {
        cwd: root,
        env: cleanEnv,
      })
      if (merge.exitCode !== 0) {
        if (merge.stdout) yield* writeStderr(merge.stdout)
        if (merge.stderr) yield* writeStderr(merge.stderr)
        if (heads.length > 1) {
          const allRefs = [base, ...refs]
          const allHeads = [pin, ...heads]
          for (let i = 0; i < allHeads.length; i += 1) {
            for (let j = i + 1; j < allHeads.length; j += 1) {
              const pair = yield* runCapture(["git", "merge-tree", "--write-tree", allHeads[i]!, allHeads[j]!], {
                cwd: root,
                env: cleanEnv,
              })
              if (pair.exitCode !== 0) {
                yield* writeErrLine(`pre-push: conflict between ${allRefs[i]!} and ${allRefs[j]!}`)
                const conflicts = pair.stdout.split(/\r?\n/).filter(line => line.startsWith("CONFLICT"))
                if (conflicts.length > 0) {
                  yield* writeErrLine(conflicts.join("\n"))
                } else if (pair.stdout) {
                  yield* writeStderr(pair.stdout)
                }
              }
            }
          }
        }
        return 1
      }
      const tree = (merge.stdout.split(/\r?\n/)[0] ?? "").trim()
      const commit = yield* runChecked(
        [
          "git",
          "-c",
          "user.name=preflight",
          "-c",
          "user.email=preflight@localhost",
          "commit-tree",
          tree,
          "-p",
          candidate,
          "-p",
          head,
          "-m",
          "Prospective merge",
        ],
        { cwd: root, env: cleanEnv },
      )
      candidate = commit.stdout.trim()
    }

    if (candidate === pin) {
      yield* writeErrLine("pre-push: no new commits relative to the base")
      return 0
    }

    const headRev = (yield* runChecked(["git", "rev-parse", "HEAD"], { cwd: root, env: cleanEnv })).stdout.trim()
    const porcelain = (
      yield* runChecked(["git", "status", "--porcelain", "--untracked-files=normal"], { cwd: root, env: cleanEnv })
    ).stdout
    let workDir = root
    if (candidate !== headRev || porcelain.length > 0) {
      yield* runChecked(["git", "worktree", "add", "--quiet", "--detach", "--no-checkout", treeDir, candidate], {
        cwd: root,
        env: cleanEnv,
      })
      workDir = treeDir
      yield* runChecked(["git", "read-tree", "--reset", "-u", "HEAD"], { cwd: workDir, env: cleanEnv })
    }

    const helpRes = yield* runCapture([bin, "--help"], { cwd: workDir, env: cleanEnv })
    if (!helpRes.stdout.includes("local --merge")) {
      yield* writeErrLine(
        "pre-push: installed guard predates merge checks. Rebuild the guard before relying on its results.",
      )
    }

    let result = 0
    const localCode = yield* runInherit([bin, "local", "--fast", "--root", workDir, "--base", pin], {
      cwd: workDir,
      env: cleanEnv,
      stdin: "",
    })
    if (localCode !== 0) result = 1

    // Use trusted hook code against the prospective merge, without a Rust build.
    const cargoDiff = yield* runCapture(
      ["git", "diff", "--quiet", "--no-renames", pin, "HEAD", "--", "Cargo.toml", "Cargo.lock", "*/Cargo.toml", "*/Cargo.lock"],
      { cwd: workDir, env: cleanEnv },
    )
    if (cargoDiff.exitCode !== 0) {
      const moonCode = yield* runInherit(
        ["bun", join(root, "scripts/ci/moon-crates.ts"), "--root", workDir, "--check-locks"],
        { cwd: workDir, env: cleanEnv, stdin: "" },
      )
      if (moonCode !== 0) result = 1
    }

    const affected = yield* runChecked(
      [
        "git",
        "diff",
        "--name-only",
        pin,
        "HEAD",
        "--",
        "fixtures/authoring_v2/domain_examples",
        "tools/norn-ts/test/domain-examples.test.ts",
        "scripts/ci/authoring-tests.ts",
        "registry/packs/canon/artifacts/canon.Catalog.interface.json",
      ],
      { cwd: workDir, env: cleanEnv },
    )
    if (affected.stdout.trim().length > 0) {
      if (cleanEnv.NORN_BIN || which("norn", cleanEnv)) {
        const smokeCode = yield* runInherit(["bun", join(root, "scripts/ci/authoring-tests.ts"), "--smoke"], {
          cwd: workDir,
          env: cleanEnv,
          stdin: "",
        })
        if (smokeCode !== 0) result = 1
      } else {
        yield* writeErrLine("pre-push: SKIP domain admission (install norn or set NORN_BIN)")
      }
    }

    const reportCode = yield* runInherit([bin, "report", "--tests", "--root", workDir, "--top", "1"], {
      cwd: workDir,
      env: cleanEnv,
      stdin: "",
    })
    if (reportCode !== 0) result = 1

    const nameGateCode = yield* runInherit(
      ["bun", join(root, "scripts/ci/name-gate.ts"), "changed", "--base", pin],
      { cwd: workDir, env: cleanEnv, stdin: "" },
    )
    if (nameGateCode !== 0) result = 1

    const headAfter = (yield* runChecked(["git", "rev-parse", "HEAD"], { cwd: workDir, env: cleanEnv })).stdout.trim()
    const statusAfter = (
      yield* runChecked(["git", "status", "--porcelain", "--untracked-files=normal"], { cwd: workDir, env: cleanEnv })
    ).stdout
    if (headAfter !== candidate || statusAfter.length > 0) {
      yield* writeErrLine("pre-push: checkout changed during validation")
      return 1
    }

    for (let index = 0; index < heads.length; index += 1) {
      const now = (
        yield* runChecked(["git", "-C", root, "rev-parse", "--verify", "--end-of-options", `${refs[index]!}^{commit}`], {
          env: cleanEnv,
        })
      ).stdout.trim()
      if (now !== heads[index]!) {
        yield* writeErrLine(`pre-push: ${refs[index]!} moved during validation`)
        return 1
      }
    }

    return result
  }).pipe(Effect.ensuring(removeWorktreeIfPresent(root, treeDir, cleanEnv)))
}

export function main(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const root = yield* repoRoot()
    const env: EnvMap = { ...currentEnv(), RUSTUP_TOOLCHAIN: "1.100.0" }
    const bin = yield* resolveGateBinary(root, env)

    const rustfmt = yield* runCapture(["rustfmt", "--version"], { cwd: root, env })
    if (rustfmt.stdout) yield* writeStderr(rustfmt.stdout)
    if (rustfmt.stderr) yield* writeStderr(rustfmt.stderr)
    if (rustfmt.exitCode !== 0) {
      return yield* Effect.fail(new ScriptError({ message: `pre-push: rustfmt exited ${rustfmt.exitCode}`, exitCode: rustfmt.exitCode }))
    }

    let partners: readonly string[] = []
    let base = env.NORN_CI_BASE || "oss/main"
    let candidates: string[] = []
    if (argv[0] === "--merge") {
      if (!argv[1]) {
        return yield* Effect.fail(new ScriptError({ message: "pre-push: supply a fetched base", exitCode: 2 }))
      }
      base = argv[1]
      candidates = ["HEAD"]
      partners = argv.slice(2)
    } else {
      if (!env.NORN_CI_BASE) {
        const oss = yield* runCapture(["git", "remote", "get-url", "oss"], { cwd: root, env })
        if (oss.exitCode !== 0) {
          base = "origin/main"
        }
      }
      const stdinText = yield* readStdinText()
      for (const rawLine of stdinText.split(/\r?\n/)) {
        const parts = rawLine.trim().split(/\s+/)
        const oid = parts[1]
        if (!oid || /^0+$/.test(oid)) continue
        candidates.push(oid)
      }
      if (candidates.length === 0) return 0
    }

    const pinRes = yield* runCapture(["git", "rev-parse", "--verify", "--end-of-options", `${base}^{commit}`], {
      cwd: root,
      env,
    })
    if (pinRes.exitCode !== 0) {
      return yield* Effect.fail(
        new ScriptError({ message: `pre-push: fetch ${base} before checking the merge`, exitCode: 2 }),
      )
    }
    const pin = pinRes.stdout.trim()

    // A pre-push hook inherits the caller's repository environment. Do not let
    // those variables redirect commands in the temporary checkout to its index.
    const localVarsRes = yield* runChecked(["git", "rev-parse", "--local-env-vars"], { cwd: root, env })
    const cleanEnv: EnvMap = { ...env }
    for (const line of localVarsRes.stdout.split(/\r?\n/)) {
      const name = line.trim()
      if (name) cleanEnv[name] = undefined
    }

    const cacheHome = cleanEnv.XDG_CACHE_HOME || join(cleanEnv.HOME ?? "", ".cache")
    const scratch = join(cacheHome, "agent-scratch")
    yield* ensureDir(scratch)

    return yield* withTempDir(
      "norn-merge.",
      tmp =>
        Effect.gen(function* () {
          for (const oid of candidates) {
            const code = yield* checkCandidate(oid, { root, bin, base, pin, partners, tmp, cleanEnv })
            if (code !== 0) return code
          }
          const baseAfter = yield* runCapture(
            ["git", "rev-parse", "--verify", "--end-of-options", `${base}^{commit}`],
            { cwd: root, env: cleanEnv },
          )
          if (baseAfter.exitCode !== 0 || baseAfter.stdout.trim() !== pin) {
            yield* writeErrLine(`pre-push: ${base} moved during validation`)
            return 1
          }
          return 0
        }),
      scratch,
    )
  })
}

export function runPrePushCli(): Promise<void> {
  return Effect.runPromise(runMain(main(currentProcess().argv.slice(2))))
}

if (import.meta.main) {
  await runPrePushCli()
}
