import { currentProcess } from "./runtime-process.ts"
import { Effect, Result } from "effect"
import { lstatSync, readFileSync, readdirSync, writeFileSync } from "./file-system.ts"
import { extname, join, relative, resolve } from "node:path"
import { formatSourceNative } from "./native-compiler.ts"
import { ProjectError, readProject } from "./project.ts"

export function formatSource(file: string, text: string): string {
  return formatSourceNative(file, text)
}

function collect(path: string, files: Set<string>): void {
  const stat = lstatSync(path)
  if (stat.isSymbolicLink()) return
  if (stat.isDirectory()) {
    for (const entry of readdirSync(path).sort()) {
      if (!["node_modules", ".norn", ".git"].includes(entry)) collect(join(path, entry), files)
    }
  } else if (stat.isFile() && [".ts", ".tsx"].includes(extname(path))) files.add(resolve(path))
}

export function fmt(args: readonly string[]): number {
  return Effect.runSync(Effect.try({
    try: () => Result.getOrThrowWith(Result.gen(function* () {
        const paths: string[] = []
        for (const arg of args) {
          if (arg === "--check" || arg === "--json") continue
          if (arg.startsWith("-")) return yield* Result.fail(new ProjectError("cli.format.usage", "Unknown formatter option; use norn fmt [path...] [--check] [--json].", 2))
          paths.push(resolve(arg))
        }
        const files = new Set<string>()
        if (!paths.length) {
          const project = readProject()
          paths.push(...project.manifest.sources.map(path => resolve(project.root, path)))
        }
        for (const path of paths) collect(path, files)
        const changed: string[] = []
        for (const file of [...files].sort()) {
          const before = readFileSync(file, "utf8")
          const after = formatSource(file, before)
          if (after === before) continue
          changed.push(relative(currentProcess().cwd(), file))
          if (!args.includes("--check")) writeFileSync(file, after)
        }
        currentProcess().stdout.write(args.includes("--json") ? `${JSON.stringify({ changed, check: args.includes("--check") })}\n` : changed.map(path => `${path}\n`).join(""))
        return args.includes("--check") && changed.length ? 1 : 0
      }), error => error),
    catch: error => error instanceof ProjectError ? error :
      new ProjectError("cli.format.io", `Cannot format sources; check paths and permissions. ${String(error)}`, 3),
  }))
}
