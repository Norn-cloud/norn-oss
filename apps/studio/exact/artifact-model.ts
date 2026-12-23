import { Schema } from "effect"
import { decodeStrict } from "./studio-schema.ts"

const plain = (most: number) => Schema.String.check(Schema.isPattern(new RegExp(`^[^\\u0000-\\u001f\\u007f\\u202a-\\u202e\\u2066-\\u2069]{0,${most}}$`)))
const Page = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9-]{0,63}$/))
const Space = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_-]{0,79}$/))
const Id = Schema.String.check(Schema.isPattern(/^[a-f0-9-]{36}$/))
const Version = Schema.Int.check(Schema.isGreaterThan(0))
const Name = plain(80).check(Schema.isPattern(/\S/))
const Title = Schema.Union([Name, Schema.Struct({ en: Name, ar: Name })])
export type ArtifactTitle = typeof Title.Type
export const titleIn = (title: ArtifactTitle, locale: string) => typeof title === "string" ? title : title[locale === "ar" ? "ar" : "en"]
export const trimmed = (title: ArtifactTitle): ArtifactTitle => typeof title === "string" ? title.trim() : { en: title.en.trim(), ar: title.ar.trim() }
export const renamed = (held: ArtifactTitle | null, title: string, locale: "en" | "ar"): ArtifactTitle => held && typeof held !== "string" ? { ...held, [locale]: title.trim() } : title.trim()
export const layouts = ["list-detail", "table", "board"] as const
const source = { page: Page, filter: plain(120), term: plain(200) }
const List = Schema.Struct({ kind: Schema.Literal("view"), ...source, layout: Schema.Literals(layouts), sort: plain(120), down: Schema.Boolean })
const Chart = Schema.Struct({ kind: Schema.Literal("chart"), ...source })
const Tile = Schema.Struct({ title: Title, figure: Schema.Literals(["count", "amount", "status"]), ...source })
const Dashboard = Schema.Struct({ kind: Schema.Literal("dashboard"), tiles: Schema.Array(Tile).check(Schema.isMinLength(1), Schema.isMaxLength(8)) })
export const ContentSchema = Schema.Union([List, Chart, Dashboard])
export type ArtifactContent = typeof ContentSchema.Type
export type ArtifactTile = typeof Tile.Type
export const CommandSchema = Schema.Union([
  Schema.Struct({ op: Schema.Literal("save"), space: Space, title: Title, content: ContentSchema }),
  Schema.Struct({ op: Schema.Literal("rename"), id: Id, version: Version, locale: Schema.Literals(["en", "ar"]), title: Name }),
  Schema.Struct({ op: Schema.Literal("move"), id: Id, version: Version, space: Space }),
  Schema.Struct({ op: Schema.Literal("pin"), id: Id, version: Version, pinned: Schema.Boolean }),
  Schema.Struct({ op: Schema.Literal("delete"), id: Id, version: Version }),
  Schema.Struct({ op: Schema.Literal("restore"), id: Id, version: Version }),
])
export type ArtifactCommand = typeof CommandSchema.Type
export const ArtifactSchema = Schema.Struct({
  id: Id, version: Version, space: Space, title: Title, content: ContentSchema, partial: Schema.Boolean, reach: Schema.Literals(["", "all", "part", "none"]), pinned: Schema.Boolean,
  maker: Schema.String, mine: Schema.Boolean, at: Schema.String,
})
export type Artifact = typeof ArtifactSchema.Type
export const ArtifactListSchema = Schema.Struct({ format: Schema.Literal("norn-artifacts/1"), revision: Schema.String, items: Schema.Array(Schema.Unknown) })
export const ArtifactResultSchema = Schema.Struct({ format: Schema.Literal("norn-artifact-change/1"), id: Id, version: Version })
export type ArtifactRefusal = "changed" | "missing" | "full" | "page"

export const readCommand = (value: unknown) => decodeStrict(CommandSchema, value)
export const readContent = (value: unknown) => decodeStrict(ContentSchema, value)
export const readTitle = (value: unknown) => decodeStrict(Title, value)
export const readArtifact = (value: unknown) => decodeStrict(ArtifactSchema, value)
export function legible<T>(read: () => T): T | null {
  try { return read() } catch { return null }
}

export type OpenPages = ReadonlyMap<string, ReadonlySet<string>>

export function openTo(content: ArtifactContent, pages: OpenPages, mine: boolean): { content: ArtifactContent; partial: boolean } | null {
  const open = ({ page, filter, term }: { page: string; filter: string; term: string }) => {
    const filters = pages.get(page)
    return !!filters && (mine || (term === "" && filters.has(filter)))
  }
  if (content.kind !== "dashboard") return open(content) ? { content, partial: false } : null
  const tiles = content.tiles.filter(open)
  return tiles.length ? { content: { kind: "dashboard", tiles }, partial: tiles.length < content.tiles.length } : null
}

export const inOrder = (items: readonly Artifact[]) => [...items].sort((a, b) => Number(b.pinned) - Number(a.pinned) || b.at.localeCompare(a.at) || a.id.localeCompare(b.id))
