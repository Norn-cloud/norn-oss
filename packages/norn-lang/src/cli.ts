#!/usr/bin/env bun
import { closeSync, constants, fstatSync, openSync, readSync, writeFileSync } from "node:fs"
import { createDefaultConvertHub } from "./convert.ts"
import { diffNorn, formatDiffReport } from "./diff.ts"
import { formatNorn } from "./fmt.ts"
import { extractEnvelopeScope, hasLossyJsonNumber, semanticSetHashFromJson } from "./hash.ts"
import { printIrToNorn } from "./print_ir.ts"
import { checkNorn, compileNorn, compileTsFile, testNorn } from "./runner.ts"
import { MAX_SOURCE_BYTES, NornLangError } from "./span.ts"

const MAX_IR_JSON_BYTES = 16 * 1024 * 1024
const MAX_SCENARIO_JSON_BYTES = 4 * 1024 * 1024
const CHUNK_BYTES = 65_536

function readBoundedTextFile(path: string, maxBytes: number): string {
  const fd = openSync(path, constants.O_RDONLY | (constants.O_NONBLOCK ?? 0))
  try {
    const st = fstatSync(fd)
    if (!st.isFile()) {
      throw new Error(`${path}: not a regular file`)
    }
    if (st.size > maxBytes) {
      throw new Error(`${path}: exceeds ${maxBytes} bytes`)
    }
    const chunks: Buffer[] = []
    let total = 0
    while (total <= maxBytes) {
      const want = Math.min(CHUNK_BYTES, maxBytes + 1 - total)
      const chunk = Buffer.alloc(want)
      const n = readSync(fd, chunk, 0, want, null)
      if (n === 0) {
        break
      }
      chunks.push(chunk.subarray(0, n))
      total += n
      if (total > maxBytes) {
        throw new Error(`${path}: exceeds ${maxBytes} bytes`)
      }
    }
    return Buffer.concat(chunks, total).toString("utf8")
  } finally {
    closeSync(fd)
  }
}

interface ParsedFlags {
  readonly values: ReadonlyMap<string, string>
  readonly bools: ReadonlySet<string>
  readonly positionals: readonly string[]
}

function parseFlags(
  args: readonly string[],
  valueFlags: ReadonlySet<string>,
  boolFlags: ReadonlySet<string>,
): { readonly ok: true; readonly parsed: ParsedFlags } | { readonly ok: false; readonly error: string } {
  const values = new Map<string, string>()
  const bools = new Set<string>()
  const positionals: string[] = []
  let afterDoubleDash = false
  for (let i = 0; i < args.length; i++) {
    const arg = args[i]!
    if (afterDoubleDash) {
      positionals.push(arg)
      continue
    }
    if (arg === "--") {
      afterDoubleDash = true
      continue
    }
    if (valueFlags.has(arg)) {
      const next = args[i + 1]
      if (next === undefined || next.length === 0 || next.startsWith("-")) {
        return { ok: false, error: `flag '${arg}' requires a value` }
      }
      if (values.has(arg)) {
        return { ok: false, error: `duplicate flag '${arg}'` }
      }
      values.set(arg, next)
      i += 1
      continue
    }
    if (boolFlags.has(arg)) {
      bools.add(arg)
      continue
    }
    if (arg.startsWith("-")) {
      return { ok: false, error: `unknown flag '${arg}'` }
    }
    positionals.push(arg)
  }
  return { ok: true, parsed: { values, bools, positionals } }
}

async function main(argv: readonly string[]): Promise<number> {
  const [cmd, target, ...rest] = argv
  if (cmd === undefined || cmd === "--help" || cmd === "-h") {
    process.stderr.write(
      "usage: norn-lang <fmt|hash|compile|check|test|print|convert|diff> <file> [after] [--from DSL] [--to DSL] [--org ORG] [--env ENV] [--check] [--write] [--no-verify] [--json] [--fail-on-widening] [--fail-on-breaking] [--out FILE] [--client-out FILE]\n",
    )
    return cmd === "--help" || cmd === "-h" ? 0 : 2
  }

  try {
    if (cmd === "diff") {
      const flagRes = parseFlags(
        argv.slice(1),
        new Set(),
        new Set(["--json", "--fail-on-widening", "--fail-on-breaking", "--help", "-h"]),
      )
      if (!flagRes.ok) {
        process.stderr.write(`${flagRes.error}\n`)
        return 1
      }
      if (flagRes.parsed.bools.has("--help") || flagRes.parsed.bools.has("-h")) {
        process.stderr.write(
          "usage: norn-lang diff <before.norn> <after.norn> [--json] [--fail-on-widening] [--fail-on-breaking]\n",
        )
        return 0
      }
      const beforePath = flagRes.parsed.positionals[0]
      const afterPath = flagRes.parsed.positionals[1]
      if (
        beforePath === undefined ||
        afterPath === undefined ||
        flagRes.parsed.positionals.length !== 2
      ) {
        process.stderr.write(
          "usage: norn-lang diff <before.norn> <after.norn> [--json] [--fail-on-widening] [--fail-on-breaking]\n",
        )
        return 1
      }
      const beforeSource = readBoundedTextFile(beforePath, MAX_SOURCE_BYTES)
      const afterSource = readBoundedTextFile(afterPath, MAX_SOURCE_BYTES)
      const report = diffNorn(beforeSource, afterSource, {
        beforeFile: beforePath,
        afterFile: afterPath,
      })
      if (flagRes.parsed.bools.has("--json")) {
        process.stdout.write(`${JSON.stringify(report, null, 2)}\n`)
      } else {
        process.stdout.write(formatDiffReport(report))
      }
      const failWidening = flagRes.parsed.bools.has("--fail-on-widening") && report.hasWidening
      const failBreaking = flagRes.parsed.bools.has("--fail-on-breaking") && report.hasBreaking
      return failWidening || failBreaking ? 2 : 0
    }

    if (target === undefined) {
      process.stderr.write(
        "usage: norn-lang <fmt|hash|compile|check|test|print|convert|diff> <file> [after] [--from DSL] [--to DSL] [--org ORG] [--env ENV] [--check] [--write] [--no-verify] [--json] [--fail-on-widening] [--fail-on-breaking] [--out FILE] [--client-out FILE]\n",
      )
      return 2
    }
    if (cmd === "fmt") {
      const flagRes = parseFlags(rest, new Set(), new Set(["--check", "--write"]))
      if (!flagRes.ok) {
        process.stderr.write(`${flagRes.error}\n`)
        return 2
      }
      if (flagRes.parsed.positionals.length > 0) {
        process.stderr.write(`unexpected positional argument: ${flagRes.parsed.positionals[0]!}\n`)
        return 2
      }
      const source = readBoundedTextFile(target, MAX_SOURCE_BYTES)
      const formatted = formatNorn(source, target)
      if (flagRes.parsed.bools.has("--check")) {
        if (formatted !== source) {
          process.stderr.write(`${target}: needs formatting\n`)
          return 1
        }
        return 0
      }
      if (flagRes.parsed.bools.has("--write")) {
        writeFileSync(target, formatted, "utf8")
      } else {
        process.stdout.write(formatted)
      }
      return 0
    }

    if (cmd === "print") {
      const flagRes = parseFlags(rest, new Set(), new Set(["--no-verify"]))
      if (!flagRes.ok) {
        process.stderr.write(`${flagRes.error}\n`)
        return 2
      }
      if (flagRes.parsed.positionals.length > 0) {
        process.stderr.write(`unexpected positional argument: ${flagRes.parsed.positionals[0]!}\n`)
        return 2
      }
      const rawText = readBoundedTextFile(target, MAX_IR_JSON_BYTES)
      if (hasLossyJsonNumber(rawText)) {
        process.stderr.write(`${target}: IR JSON contains a numeric literal that loses precision under JavaScript Number parsing\n`)
        return 1
      }
      const raw = JSON.parse(rawText) as Record<string, unknown>[]
      const printed = formatNorn(printIrToNorn(raw), `${target}.norn`)
      if (!flagRes.parsed.bools.has("--no-verify")) {
        const expectedHash = semanticSetHashFromJson(rawText)
        const scope = extractEnvelopeScope(raw)
        const recompiled = await compileNorn(printed, { file: `${target}.norn`, ...scope })
        if (recompiled.semanticHash !== expectedHash) {
          process.stderr.write(`hash mismatch after print round-trip: expected ${expectedHash}, got ${recompiled.semanticHash}\n`)
          return 1
        }
      }
      process.stdout.write(printed)
      return 0
    }

    if (cmd === "convert") {
      const flagRes = parseFlags(rest, new Set(["--from", "--to", "--out", "--org", "--env"]), new Set())
      if (!flagRes.ok) {
        process.stderr.write(`${flagRes.error}\n`)
        return 2
      }
      if (flagRes.parsed.positionals.length > 0) {
        process.stderr.write(`unexpected positional argument: ${flagRes.parsed.positionals[0]!}\n`)
        return 2
      }
      const hub = createDefaultConvertHub()
      const fromDsl = flagRes.parsed.values.get("--from") ?? hub.inferFromExtension(target)
      const toDsl = flagRes.parsed.values.get("--to")
      if (fromDsl === undefined || toDsl === undefined) {
        process.stderr.write("usage: norn-lang convert <file> [--from norn|ts|ir] --to <norn|ts|ir> [--out FILE] [--org ORG] [--env ENV]\n")
        return 2
      }
      const limit = fromDsl.toLowerCase() === "ir" ? MAX_IR_JSON_BYTES : MAX_SOURCE_BYTES
      const source = readBoundedTextFile(target, limit)
      const org = flagRes.parsed.values.get("--org")
      const env = flagRes.parsed.values.get("--env")
      const outFile = flagRes.parsed.values.get("--out")
      const converted = await hub.convert({
        from: fromDsl,
        to: toDsl,
        source,
        options: {
          file: target,
          ...(org !== undefined ? { org } : {}),
          ...(env !== undefined ? { env } : {}),
        },
      })
      if (outFile !== undefined) {
        writeFileSync(outFile, converted.output, "utf8")
      } else {
        process.stdout.write(converted.output)
      }
      return 0
    }

    if (cmd === "hash") {
      const flagRes = parseFlags(rest, new Set(["--org", "--env"]), new Set())
      if (!flagRes.ok) {
        process.stderr.write(`${flagRes.error}\n`)
        return 2
      }
      if (flagRes.parsed.positionals.length > 0) {
        process.stderr.write(`unexpected positional argument: ${flagRes.parsed.positionals[0]!}\n`)
        return 2
      }
      const org = flagRes.parsed.values.get("--org")
      const env = flagRes.parsed.values.get("--env")
      const scopeOpts = { ...(org !== undefined ? { org } : {}), ...(env !== undefined ? { env } : {}) }
      let compiled
      if (target.endsWith(".ts")) {
        readBoundedTextFile(target, MAX_SOURCE_BYTES)
        compiled = await compileTsFile(target, scopeOpts)
      } else {
        compiled = await compileNorn(readBoundedTextFile(target, MAX_SOURCE_BYTES), { file: target, ...scopeOpts })
      }
      process.stdout.write(`${JSON.stringify({
        semanticHash: compiled.semanticHash,
        definitions: Object.fromEntries(compiled.definitionHashes),
      }, null, 2)}\n`)
      return 0
    }

    if (cmd === "compile") {
      const flagRes = parseFlags(rest, new Set(["--out", "--client-out", "--org", "--env"]), new Set())
      if (!flagRes.ok) {
        process.stderr.write(`${flagRes.error}\n`)
        return 2
      }
      if (flagRes.parsed.positionals.length > 0) {
        process.stderr.write(`unexpected positional argument: ${flagRes.parsed.positionals[0]!}\n`)
        return 2
      }
      const outFile = flagRes.parsed.values.get("--out")
      const clientFile = flagRes.parsed.values.get("--client-out")
      const org = flagRes.parsed.values.get("--org")
      const env = flagRes.parsed.values.get("--env")
      const compiled = await compileNorn(readBoundedTextFile(target, MAX_SOURCE_BYTES), {
        file: target,
        withClient: clientFile !== undefined,
        ...(org !== undefined ? { org } : {}),
        ...(env !== undefined ? { env } : {}),
      })
      const json = compiled.rawArtifactsJson.endsWith("\n") ? compiled.rawArtifactsJson : `${compiled.rawArtifactsJson}\n`
      if (outFile !== undefined) {
        writeFileSync(outFile, json, "utf8")
      } else {
        process.stdout.write(json)
      }
      if (clientFile !== undefined && compiled.clientCode !== undefined) {
        writeFileSync(clientFile, compiled.clientCode, "utf8")
      }
      return 0
    }

    if (cmd === "check") {
      const flagRes = parseFlags(rest, new Set(["--org", "--env"]), new Set())
      if (!flagRes.ok) {
        process.stderr.write(`${flagRes.error}\n`)
        return 2
      }
      if (flagRes.parsed.positionals.length > 0) {
        process.stderr.write(`unexpected positional argument: ${flagRes.parsed.positionals[0]!}\n`)
        return 2
      }
      const org = flagRes.parsed.values.get("--org")
      const env = flagRes.parsed.values.get("--env")
      const res = await checkNorn(readBoundedTextFile(target, MAX_SOURCE_BYTES), {
        file: target,
        ...(org !== undefined ? { org } : {}),
        ...(env !== undefined ? { env } : {}),
      })
      for (const d of res.diagnostics) {
        process.stderr.write(`${d.span.file}:${d.span.line}:${d.span.col} [${d.code}] ${d.message}\n`)
      }
      process.stdout.write(`${JSON.stringify({
        admitted: res.admitted,
        receiptSha256: res.receiptSha256 ?? null,
        diagnostics: res.diagnostics,
      }, null, 2)}\n`)
      return res.admitted ? 0 : 1
    }

    if (cmd === "test") {
      const flagRes = parseFlags(rest, new Set(["--org", "--env"]), new Set())
      if (!flagRes.ok) {
        process.stderr.write(`${flagRes.error}\n`)
        return 2
      }
      const scenarioPath = flagRes.parsed.positionals[0]
      if (scenarioPath === undefined || flagRes.parsed.positionals.length > 1) {
        process.stderr.write("usage: norn-lang test <file.norn> <scenario.json> [--org ORG] [--env ENV]\n")
        return 2
      }
      const org = flagRes.parsed.values.get("--org")
      const env = flagRes.parsed.values.get("--env")
      const scenario = JSON.parse(readBoundedTextFile(scenarioPath, MAX_SCENARIO_JSON_BYTES)) as Record<string, unknown>
      if (org !== undefined && typeof scenario["org"] === "string" && scenario["org"] !== org) {
        process.stderr.write(`flag '--org' (${org}) conflicts with scenario org (${scenario["org"]})\n`)
        return 2
      }
      if (env !== undefined && typeof scenario["env"] === "string" && scenario["env"] !== env) {
        process.stderr.write(`flag '--env' (${env}) conflicts with scenario env (${scenario["env"]})\n`)
        return 2
      }
      const res = await testNorn(readBoundedTextFile(target, MAX_SOURCE_BYTES), scenario, {
        file: target,
        ...(org !== undefined ? { org } : {}),
        ...(env !== undefined ? { env } : {}),
      })
      process.stdout.write(`${JSON.stringify(res.rawReport, null, 2)}\n`)
      return res.ok ? 0 : 1
    }

    process.stderr.write(`unknown command: ${cmd}\n`)
    return 2
  } catch (error) {
    if (error instanceof NornLangError) {
      for (const d of error.diagnostics) {
        process.stderr.write(`${d.span.file}:${d.span.line}:${d.span.col} [${d.code}] ${d.message}\n`)
      }
      return 1
    }
    process.stderr.write(`${String(error)}\n`)
    return 1
  }
}

if (import.meta.main) {
  process.exitCode = await main(process.argv.slice(2))
}
