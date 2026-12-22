import { readdirSync, readFileSync, writeFileSync } from "node:fs"
import { basename, join, relative, resolve } from "node:path"
import { packLooks, typeIdentities, identityTones } from "../exact/identity.ts"
import { modelGraph } from "../exact/model-graph.ts"
import type { Blueprint, DraftObject } from "../exact/studio-schema.ts"
import { domainProgram } from "./domain-source.ts"
import { domainImpact } from "./studio-domain-impact.ts"
import { messages } from "./exact-strings.ts"
import { identityWords, keepLooks, projectIdentities, rowLooks } from "./studio-identity.ts"
import { blank } from "./studio-project.ts"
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
    return domain ? [...source.matchAll(/^export const \w+ = Norn\.object\(\w+, \{\s*name: "(\w+)"/gm)].map(match => ({ type: domain + "." + match[1] })) : []
  })
}

export function lookErrors(types: readonly string[], looks: Readonly<Record<string, { icon: string; tone: string }>> = packLooks) {
  const alike = (domain: string, own: readonly string[]) => (["icon", "tone"] as const).flatMap(part => {
    const used = own.flatMap(type => looks[type] ? [looks[type][part]] : [])
    const spare = part === "icon" || new Set(used).size < identityTones.length
    return spare && new Set(used).size < used.length ? [`${domain}: two types share ${part === "icon" ? "an icon" : "a colour while another is free"}; change packLooks in identity.ts`] : []
  })
  return [
    ...types.filter(type => !looks[type]).map(type => `${type}: has no saved icon and colour; add it to packLooks in identity.ts`),
    ...Object.keys(looks).filter(type => !types.includes(type)).map(type => `${type}: is not a pack type; remove it from packLooks in identity.ts`),
    ...[...Map.groupBy(types, type => type.slice(0, type.lastIndexOf(".")))].flatMap(([domain, own]) => alike(domain, own)),
  ]
}

export function keptErrors(names: readonly string[]) {
  const errors: string[] = []
  const draft = (count: number, kept: ReadonlyMap<string, DraftObject["identity"]>): Blueprint => ({ ...blank(), domains: [{ namespace: "shop", version: "", scope: [], access: "shop.reader", interfaces: [], settings: [], declarations: [],
    objects: names.slice(0, count).map(name => { const identity = kept.get(name); return { name, fields: [], links: [], unique: [], ownedRows: [], implements: ["core.Process"], ...identity ? { identity } : {} } }) }] })
  let before = blank(), kept: ReadonlyMap<string, DraftObject["identity"]> = new Map()
  for (let count = 1; count <= names.length; count++) {
    const next = draft(count, kept)
    keepLooks(before, next)
    const now = new Map(next.domains![0]!.objects.map(object => [object.name, object.identity]))
    const added = names[count - 1]!, looks = [...now.values()]
    if (looks.some(look => !look?.icon || !look.tone)) errors.push(`${added}: was saved without an icon and colour`)
    for (const [name, look] of kept) if (look?.icon !== now.get(name)?.icon || look?.tone !== now.get(name)?.tone) errors.push(`${name}: changed its look when ${added} was added`)
    if (new Set(looks.map(look => look?.tone)).size < Math.min(count, identityTones.length)) errors.push(`${added}: shares a colour while another is free`)
    if (new Set(looks.map(look => look?.icon + "/" + look?.tone)).size < count) errors.push(`${added}: looks the same as another type`)
    before = next
    kept = now
  }
  const bare = draft(names.length, new Map()), first = structuredClone(bare), extra = structuredClone(bare)
  keepLooks(bare, first)
  if (domainProgram(first.domains!) !== domainProgram(bare.domains!)) errors.push("Saving a look changed the compiled definition")
  if (domainImpact(bare, first).changes.length) errors.push("Saving the usual look showed up as a change to review")
  extra.domains![0]!.objects.unshift({ ...structuredClone(extra.domains![0]!.objects[0]!), name: "AddedLater" })
  keepLooks(bare, extra)
  const terms: { id: string; kind: string; flag: boolean }[] = []
  rowLooks({ panel: { terms } }, first)
  for (const card of modelGraph(first, projectIdentities(first)).cards) {
    const listed = terms.find(term => term.kind === "look/" + card.id)?.id, drawn = card.look[0]
    if (!drawn || listed !== drawn.icon + "/" + drawn.tone) errors.push(`${card.title}: the list and the diagram show different icons or colours`)
  }
  for (const object of first.domains![0]!.objects) {
    const later = extra.domains![0]!.objects.find(item => item.name === object.name)?.identity
    if (later?.icon !== object.identity?.icon || later?.tone !== object.identity?.tone) errors.push(`${object.name}: an unsaved look changed when a type was added`)
  }
  return errors
}

const words = ["Order", "OrderList", "Supplier", "Zorb", "Invoice", "Payment", "Refund", "Leave", "Employee", "Vehicle", "Site", "Frob", "Count", "Review", "Ticket", "Case"]
const orders = Array.from({ length: 40 }, (_, seed) => words.map((word, at) => ({ word, key: Math.imul(at + 1, 2654435761 + seed * 40503) >>> 0 })).sort((a, b) => a.key - b.key).map(item => item.word))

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
  const types = packTypes(root), looks = typeIdentities(types)
  errors.push(...lookErrors(types.map(item => item.type)), ...new Set(orders.flatMap(keptErrors)),
    ...identityWords.filter(word => !Object.hasOwn(messages, word)).map(word => `${word}: has no Arabic; add it to exact-strings.ts`))
  if (errors.length) {
    for (const error of errors) console.error(error)
    process.exit(1)
  }
  const clashes = [...looks].filter(([, look]) => look.clash)
  console.log(`identity: ${found.length} places still pick their own mark; ${looks.size} pack types, ${clashes.length} with a second-choice icon`)
  for (const [type, look] of clashes) console.log(`${type} shows ${look.icon} because ${look.clash} has its usual icon`)
}
