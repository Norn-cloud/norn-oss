import { describe, expect, test } from "bun:test"
import { dirname, join, resolve } from "node:path"
import {
  Effect,
  chmodSync,
  copyFileSync,
  currentEnv,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  runCapture,
  sha256Bytes,
  symlinkSync,
  writeFileSync,
} from "./lib/runtime.ts"

const SCRIPT = resolve(import.meta.dir, "name-gate.ts")
const SOURCE_ROOT = resolve(import.meta.dir, "../..")
const SALT = "test-salt"

function digest(kind: string, text: string): string {
  return sha256Bytes(`${SALT}\0${kind}\0${text}`).slice(0, 16)
}

const TERMS = {
  format: "norn-name-gate/1",
  salt: SALT,
  word_lengths: [1, 2],
  words: [
    { hash: digest("ci", "zorblax"), id: "R1" },
    { hash: digest("cs", "QX"), id: "R2" },
    { hash: digest("ci", "velvet harbour"), id: "R3" },
  ],
  raw_anchors: [
    { first: "s", fold: true, word: false, length: 15 },
    { first: "o", fold: true, word: true, length: 9 },
  ],
  raw: [
    { hash: digest("ci", "secret-ops-repo"), id: "R4" },
    { hash: digest("wci", "omni-desk"), id: "R5" },
  ],
}

function withTempRepo(use: (root: string, base: string) => void): void {
  const scratch = mkdtempSync(join(currentEnv().TMPDIR || "/tmp", "norn-name-gate-test-"))
  Effect.runSync(
    Effect.ensuring(
      Effect.sync(() => {
        mkdirSync(join(scratch, ".github"), { recursive: true })
        writeFileSync(join(scratch, ".github/name-gate.json"), JSON.stringify(TERMS), "utf8")
        const run = (cmd: readonly [string, ...string[]]) =>
          Effect.runSync(runCapture(cmd, { cwd: scratch }))
        run(["git", "init", "-q", "-b", "main"])
        run(["git", "config", "user.email", "t@example.invalid"])
        run(["git", "config", "user.name", "t"])
        writeFileSync(join(scratch, "README.md"), "clean\n", "utf8")
        run(["git", "add", "-A"])
        run(["git", "commit", "-q", "-m", "c"])
        const base = run(["git", "rev-parse", "HEAD"]).stdout.trim()
        use(scratch, base)
      }),
      Effect.sync(() => rmSync(scratch, { recursive: true, force: true })),
    ),
  )
}

function gate(root: string, args: readonly string[], stdin?: string) {
  return Effect.runSync(
    runCapture(["bun", SCRIPT, "--root", root, ...args], {
      cwd: root,
      ...(stdin !== undefined ? { stdin } : {}),
    }),
  )
}

function writeAndCommit(root: string, files: readonly (readonly [string, string | Uint8Array])[]): string {
  for (const [rel, body] of files) {
    const target = join(root, rel)
    mkdirSync(dirname(target), { recursive: true })
    writeFileSync(target, body)
  }
  Effect.runSync(runCapture(["git", "add", "-A"], { cwd: root }))
  Effect.runSync(runCapture(["git", "commit", "-q", "-m", "c"], { cwd: root }))
  return Effect.runSync(runCapture(["git", "rev-parse", "HEAD"], { cwd: root })).stdout.trim()
}

describe("name-gate", () => {
  test("text table matches all private terms, secrets, and residue without leaking text", () => {
    withTempRepo(root => {
      const cases: readonly (readonly [string, number, readonly string[]])[] = [
        ["nothing private here", 0, []],
        ["Zorblax wrote it", 1, ["text:1: matches private term R1"]],
        ["zorblaxian is fine", 0, []],
        ["QX said", 1, ["text:1: matches private term R2"]],
        ["qx or QXR is fine", 0, []],
        ["near the\nVelvet   Harbour", 1, ["text:2: matches private term R3"]],
        ["velvet\nharbour", 1, ["text:1: matches private term R3"]],
        ["velvet-harbourside", 0, []],
        ["see SECRET-OPS-REPOSITORY", 1, ["text:1: matches private term R4"]],
        ["omni-desk ships", 1, ["text:1: matches private term R5"]],
        ["omni-desks and xomni-desk", 0, []],
        [`token ghp_${"a".repeat(36)}`, 1, ["text:1: matches private term secret-github-token"]],
        ["as the lead " + "ruling said", 1, ["text:1: matches private term residue-ruling"]],
        ["fixed in r" + "ound 2 after review", 1, ["text:1: matches private term residue-round"]],
        ["the " + "T3" + "-NUM-1 encoding", 1, ["text:1: matches private term residue-task-id"]],
        ["const D10: Decimal = dec!(10);", 0, []],
      ]
      for (const [text, code, lines] of cases) {
        const done = gate(root, ["text"], text)
        expect(done.exitCode).toBe(code)
        const matchedLines = done.stderr.split(/\r?\n/).filter(line => line.startsWith("text:"))
        expect(matchedLines).toEqual([...lines])
        expect(done.stderr).not.toContain(text)
      }
    })
  })

  test("changed files, paths, and binary runs", () => {
    withTempRepo((root, base) => {
      const binPayload = new Uint8Array([
        0x00, 0x01,
        ...new TextEncoder().encode("Velvet Harbour"),
        0x00, 0xff,
      ])
      const head = writeAndCommit(root, [
        ["docs/zorblax.md", "clean\n"],
        ["crates/a.rs", "// clean\n"],
        ["assets/blob.bin", binPayload],
      ])
      const done = gate(root, ["changed", "--base", base, "--rev", head])
      expect(done.exitCode).toBe(1)
      expect(done.stderr).toContain("docs/zorblax.md (path):0: matches private term R1")
      expect(done.stderr).toContain("assets/blob.bin:1: matches private term R3")
      expect(done.stderr).not.toContain("crates/a.rs")
      expect(gate(root, ["changed", "--base", head, "--rev", head]).exitCode).toBe(0)
    })
  })

  test("tree and a bad terms file", () => {
    withTempRepo(root => {
      expect(gate(root, ["tree"]).exitCode).toBe(0)
      writeFileSync(join(root, ".github/name-gate.json"), "{}", "utf8")
      expect(gate(root, ["tree"]).exitCode).toBe(2)
    })
  })

  test("merge preflight checks committed tree and isolates conflicts", () => {
    const tmp = mkdtempSync(join(currentEnv().TMPDIR || "/tmp", "norn-merge-preflight-"))
    Effect.runSync(
      Effect.ensuring(
        Effect.sync(() => {
          const repo = join(tmp, "repo")
          mkdirSync(repo, { recursive: true })
          const baseEnv = currentEnv()
          const env: Record<string, string> = {
            ...baseEnv,
            XDG_CACHE_HOME: tmp,
            NORN_GATE_BIN: join(tmp, "guard"),
            PATH: `${tmp}:${baseEnv.PATH ?? ""}`,
          }
          const formatter = join(tmp, "rustfmt")
          writeFileSync(formatter, '#!/bin/sh\ntest "$1" = --version\n', "utf8")
          chmodSync(formatter, 0o755)

          const git = (...args: string[]) =>
            Effect.runSync(runCapture(["git", ...args], { cwd: repo, env })).stdout.trim()

          git("init", "-q")
          git("config", "user.email", "test@localhost")
          git("config", "user.name", "test")
          for (const rel of [
            "scripts/ci/name-gate.ts",
            "scripts/ci/lib/runtime.ts",
            "tools/norn-ts/src/script-runtime.ts",
            "tools/norn-ts/src/environment.ts",
            "tools/norn-ts/src/file-system.ts",
            "tools/norn-ts/src/runtime-process.ts",
            ".github/name-gate.json",
          ]) {
            const dest = join(repo, rel)
            mkdirSync(dirname(dest), { recursive: true })
            copyFileSync(join(SOURCE_ROOT, rel), dest)
          }
          symlinkSync(join(SOURCE_ROOT, "tools/norn-ts/node_modules"), join(repo, "tools/norn-ts/node_modules"))
          writeFileSync(join(repo, ".github/name-gate.json"), JSON.stringify(TERMS), "utf8")
          const guard = join(tmp, "guard")
          writeFileSync(
            guard,
            [
              "#!/usr/bin/env bash",
              "set -eu",
              "case $1 in",
              "  --help) echo 'local --merge' ;;",
              '  local) test "$(cat feature)" = committed && test -f upstream && test -f partner || exit 1 ;;',
              '  report) test "$2" = --tests && test ! -f blocked ;;',
              "  *) exit 2 ;;",
              "esac",
              "",
            ].join("\n"),
            "utf8",
          )
          chmodSync(guard, 0o755)

          git("add", ".")
          git("commit", "-qm", "root")
          git("switch", "-qc", "base")
          writeFileSync(join(repo, "upstream"), "base", "utf8")
          git("add", ".")
          git("commit", "-qm", "upstream")
          git("switch", "-qc", "partner", "HEAD^")
          writeFileSync(join(repo, "partner"), "partner", "utf8")
          git("add", "partner")
          git("commit", "-qm", "partner")
          git("switch", "-qc", "candidate", "HEAD^")

          const trials: readonly (readonly [string, string, number])[] = [
            ["feature", "committed", 0],
            ["term.md", "zorblax", 1],
            ["term.md", "clean", 0],
            ["blocked", "ratchet", 1],
            ["upstream", "conflict", 1],
          ]
          for (const [file, value, expected] of trials) {
            writeFileSync(join(repo, file), value, "utf8")
            git("add", file)
            git("commit", "-qm", file)
            writeFileSync(join(repo, "feature"), "uncommitted", "utf8")
            const before = git("worktree", "list", "--porcelain")
            const result = Effect.runSync(
              runCapture(["bash", join(SOURCE_ROOT, "scripts/githooks/pre-push"), "--merge", "base", "partner"], {
                cwd: repo,
                env,
              }),
            )
            expect(result.exitCode).toBe(expected)
            if (file === "upstream") {
              expect(result.stderr).toContain("CONFLICT")
              expect(result.stderr).toContain("conflict between base and HEAD")
            }
            expect(git("worktree", "list", "--porcelain")).toBe(before)
            expect(readFileSync(join(repo, "feature"), "utf8")).toBe("uncommitted")
            expect(readdirSync(join(tmp, "agent-scratch"))).toEqual([])
          }
        }),
        Effect.sync(() => rmSync(tmp, { recursive: true, force: true })),
      ),
    )
  })
})
