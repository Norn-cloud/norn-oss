import { readdirSync, readFileSync, writeFileSync } from "node:fs"
import { basename, join, relative, resolve } from "node:path"
import { typeIdentities } from "../exact/identity.ts"
import { resolveBase } from "./check-ui-lint.ts"

export const parts = ["initials", "icon", "tone"] as const
export type Part = typeof parts[number]
export type IdentityList = Record<Part, Record<string, number>>
export type OwnMark = { part: Part; file: string; line: number }

const picked: Record<Part, RegExp> = {
  initials: /\brecordInitials\(|\.map\(\w+ => \w+(?:\[0\]|\.(?:slice\(0, ?1\)|charAt\(0\)))\)\.join\(|\btext \w+\.initials?\b|\btext initials?\b/,
  icon: /\bappIcons?\b(?!.*\bfrom ")|\bdistinctIcons\b/,
  tone: /\b(?:tones|tint|palette|colou?rs)\w*\[[^\]]*%|\btint: ?\w+ ?% ?\d|\.tint == \d|\btone: ?tone\(/i,
}
const owners = new Set(["identity.ts", "identity.contract", "identity-mark.contract", "work-items.ts", "check-identity.ts"])

export function ownMarks(files: Readonly<Record<string, string>>): OwnMark[] {
  return Object.entries(files).flatMap(([file, source]) => owners.has(basename(file)) ? [] : source.split("\n").flatMap((text, at) =>
    parts.flatMap(part => picked[part].test(text) ? [{ part, file, line: at + 1 }] : [])))
}

export function markErrors(found: readonly OwnMark[], listed: IdentityList, base?: IdentityList) {
  return parts.flatMap(part => {
    const counts = Object.fromEntries(Map.groupBy(found.filter(item => item.part === part), item => item.file).entries().map(([file, items]) => [file, items.length]))
    return [...new Set([...Object.keys(counts), ...Object.keys(listed[part])])].flatMap(file => {
      const now = counts[file] ?? 0, kept = listed[part][file] ?? 0, before = base?.[part][file] ?? 0
      return [
        ...now > kept ? [`${file}: picks its own ${part} for an object (${found.filter(item => item.part === part && item.file === file).map(item => item.line).join(", ")}); use a mark from identity.ts`] : [],
        ...now < kept ? [`${file}: picks its own ${part} ${now} times, not ${kept}; lower ui-identity.json`] : [],
        ...base && kept > before ? [`${file}: ${part} was raised in ui-identity.json; the list only shrinks`] : [],
      ]
    })
  })
}

const listOf = (found: readonly OwnMark[]) => Object.fromEntries(parts.map(part => [part, Object.fromEntries([...Map.groupBy(found.filter(item => item.part === part), item => item.file)]
  .map(([file, items]) => [file, items.length] as const).sort(([a], [b]) => a < b ? -1 : 1))])) as IdentityList

function packTypes(root: string) {
  const sources = [join(root, "exact/purchasing.norn.ts"), ...readdirSync(join(root, "packs")).flatMap(pack => {
    const dir = join(root, "packs", pack, "src")
    try { return readdirSync(dir).filter(file => file.endsWith(".norn.ts")).map(file => join(dir, file)) } catch { return [] }
  })]
  return sources.flatMap(path => {
    const source = readFileSync(path, "utf8"), domain = /namespace: "(\w+)"/.exec(source)?.[1]
    return domain ? [...source.matchAll(/^export const (\w+) = Norn\.object\(/gm)].map(match => ({ type: domain + "." + match[1] })) : []
  })
}

if (import.meta.main) {
  const root = resolve(import.meta.dir, ".."), path = join(root, "ui-identity.json"), args = process.argv.slice(2)
  const read = (dir: string, keep: (file: string) => boolean) => readdirSync(join(root, dir)).filter(keep).map(file => [dir + "/" + file, readFileSync(join(root, dir, file), "utf8")] as const)
  const found = ownMarks(Object.fromEntries([...read("exact", file => /\.(?:ts|contract)$/.test(file)), ...read("scripts", file => /^studio-.*\.ts$/.test(file))]))
  if (args.includes("--write")) writeFileSync(path, JSON.stringify(listOf(found), null, 2) + "\n")
  const git = (command: string[]) => {
    const result = Bun.spawnSync(["git", ...command], { cwd: root, stdout: "pipe", stderr: "pipe" })
    return result.exitCode === 0 ? result.stdout.toString() : undefined
  }
  const at = args.indexOf("--base"), base = resolveBase(root, at < 0 ? undefined : args[at + 1])
  const prior = git(["show", `${base}:${relative(git(["rev-parse", "--show-toplevel"])!.trim(), path)}`])
  const errors = markErrors(found, JSON.parse(readFileSync(path, "utf8")) as IdentityList, prior ? JSON.parse(prior) as IdentityList : undefined)
  if (errors.length) {
    for (const error of errors) console.error(error)
    process.exit(1)
  }
  const looks = typeIdentities(packTypes(root)), clashes = [...looks].filter(([, look]) => look.clash)
  console.log(`identity: ${found.length} places still pick their own mark; ${looks.size} pack types, ${clashes.length} with a second-choice icon`)
  for (const [type, look] of clashes) console.log(`${type} shows ${look.icon} because ${look.clash} has its usual icon`)
}
