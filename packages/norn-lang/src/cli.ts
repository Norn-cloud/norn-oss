#!/usr/bin/env bun
import { readFileSync, writeFileSync } from "node:fs"
import { formatNorn } from "./fmt.ts"
import { semanticSetHash } from "./hash.ts"
import { printIrToNorn } from "./print_ir.ts"
import { checkNorn, compileNorn, compileTsFile, testNorn } from "./runner.ts"
import { NornLangError } from "./span.ts"

function extractEnvelopeScope(
  envelopes: readonly Record<string, unknown>[],
): { readonly org?: string; readonly env?: string } {
  let org: string | undefined
  let env: string | undefined
  for (const item of envelopes) {
    const scope = item["scope"]
    if (scope === null || typeof scope !== "object" || Array.isArray(scope)) {
      continue
    }
    const rec = scope as Record<string, unknown>
    const orgId = typeof rec["orgId"] === "string" ? rec["orgId"] : undefined
    const envId = typeof rec["environmentId"] === "string" ? rec["environmentId"] : undefined
    if (orgId !== undefined) {
      if (org !== undefined && org !== orgId) {
        throw new Error(`mixed scope.orgId values in artifact set: '${org}' vs '${orgId}'`)
      }
      org = orgId
    }
    if (envId !== undefined) {
      if (env !== undefined && env !== envId) {
        throw new Error(`mixed scope.environmentId values in artifact set: '${env}' vs '${envId}'`)
      }
      env = envId
    }
  }
  return { ...(org !== undefined ? { org } : {}), ...(env !== undefined ? { env } : {}) }
}

async function main(argv: readonly string[]): Promise<number> {
  const [cmd, target, ...rest] = argv
  if (cmd === undefined || target === undefined || cmd === "--help" || cmd === "-h") {
    process.stderr.write(
      "usage: norn-lang <fmt|hash|compile|check|test|print> <file> [--check] [--write] [--no-verify] [--out FILE] [--client-out FILE]\n",
    )
    return cmd === "--help" || cmd === "-h" ? 0 : 2
  }

  try {
    if (cmd === "fmt") {
      const source = readFileSync(target, "utf8")
      const formatted = formatNorn(source, target)
      if (rest.includes("--check")) {
        if (formatted !== source) {
          process.stderr.write(`${target}: needs formatting\n`)
          return 1
        }
        return 0
      }
      if (rest.includes("--write")) {
        writeFileSync(target, formatted, "utf8")
      } else {
        process.stdout.write(formatted)
      }
      return 0
    }

    if (cmd === "print") {
      const raw = JSON.parse(readFileSync(target, "utf8")) as Record<string, unknown>[]
      const printed = formatNorn(printIrToNorn(raw), `${target}.norn`)
      if (!rest.includes("--no-verify")) {
        const expectedHash = semanticSetHash(raw)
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

    if (cmd === "hash") {
      const compiled = target.endsWith(".ts")
        ? await compileTsFile(target)
        : await compileNorn(readFileSync(target, "utf8"), { file: target })
      process.stdout.write(`${JSON.stringify({
        semanticHash: compiled.semanticHash,
        definitions: Object.fromEntries(compiled.definitionHashes),
      }, null, 2)}\n`)
      return 0
    }

    if (cmd === "compile") {
      const outIdx = rest.indexOf("--out")
      const clientIdx = rest.indexOf("--client-out")
      const outFile = outIdx >= 0 ? rest[outIdx + 1] : undefined
      const clientFile = clientIdx >= 0 ? rest[clientIdx + 1] : undefined
      const compiled = await compileNorn(readFileSync(target, "utf8"), {
        file: target,
        withClient: clientFile !== undefined,
      })
      const json = `${JSON.stringify(compiled.artifacts, null, 2)}\n`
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
      const res = await checkNorn(readFileSync(target, "utf8"), { file: target })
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
      const scenarioPath = rest[0]
      if (scenarioPath === undefined) {
        process.stderr.write("usage: norn-lang test <file.norn> <scenario.json>\n")
        return 2
      }
      const scenario = JSON.parse(readFileSync(scenarioPath, "utf8")) as Record<string, unknown>
      const res = await testNorn(readFileSync(target, "utf8"), scenario, { file: target })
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
