import { readdirSync, readFileSync } from "node:fs"
import { join, resolve } from "node:path"

export type Fault = { rule: "ui.pill.radius" | "ui.shell.header_row" | "ui.shell.submenu" | "ui.shell.app_tile" | "ui.shell.tile_name" | "ui.shell.ground"; file: string; line: number; say: string }

const slots = 8, round = 512
const cut = /ellipsis|line-clamp|white-space="nowrap"|overflow="hidden"/
const pages = /\bitems=\(?(?:pins|pages|items|spaces|slots|panel\.sections)\b/

export function shellFaults(files: Readonly<Record<string, string>>, theme: string): Fault[] {
  const faults: Fault[] = []
  const lines = Object.entries(files).flatMap(([file, source]) => source.split("\n").map((text, at) => ({ file, line: at + 1, text })))
  const block = (file: string, name: string) => {
    const own = lines.filter(row => row.file === file), start = own.findIndex(row => row.text === `component ${name}`)
    if (start < 0) return []
    const end = own.findIndex((row, at) => at > start && /^\S/.test(row.text))
    return own.slice(start, end < 0 ? undefined : end)
  }
  const add = (rule: Fault["rule"], row: { file: string; line: number }, say: string) => faults.push({ rule, file: row.file, line: row.line, say })
  const px = (name: string) => Number(new RegExp(`^\\s*${name.replace(".", "\\.")}: length = (\\d+)px$`, "m").exec(theme)?.[1] ?? 0)

  for (const name of ["radius.segmentTrack", "radius.segment"])
    if (px(name) < round) add("ui.pill.radius", { file: "app.forma", line: theme.split("\n").findIndex(text => text.includes(name + ":")) + 1 }, `${name} is ${px(name)}px; a switch is a full pill`)
  lines.forEach((row, at) => {
    if (!/\bpadding="segment\.inset"/.test(row.text)) return
    if (!lines.slice(Math.max(0, at - 2), at + 3).some(near => near.file === row.file && near.text.includes('border-radius="radius.segmentTrack"')))
      add("ui.pill.radius", row, "a switch track takes radius.segmentTrack")
  })

  const bars = lines.filter(row => /\bheight="size\.bar"/.test(row.text))
  for (const row of bars) {
    if (row.file !== "page-head.contract") add("ui.shell.header_row", row, "only PageHead draws the header row")
    else if (/flex-wrap/.test(row.text)) add("ui.shell.header_row", row, "the header stays on one row")
  }
  if (bars.filter(row => row.file === "page-head.contract").length !== 1) add("ui.shell.header_row", { file: "page-head.contract", line: 1 }, "PageHead has exactly one row of size.bar")
  for (const name of ["HeadMenu", "PageHead"]) for (const row of block("page-head.contract", name))
    if (/^\s+text /.test(row.text) && cut.test(row.text)) add("ui.shell.header_row", row, "a page name is never cut; the header grows")
  for (const file of Object.keys(files)) {
    const frame = lines.find(row => row.file === file && /^\s+WorkspaceFrame\(/.test(row.text))
    if (frame && !files[file]!.includes("PageHead(")) add("ui.shell.header_row", frame, "a screen in the frame names itself with PageHead")
  }

  for (const [file, name] of [["registry.contract", "SpaceRail"], ["registry.contract", "MobileApplets"], ["page-head.contract", "PageHead"]] as const) {
    const rows = block(file, name)
    if (!rows.some(row => /^\s+(?:SpacePages|SpaceContents)\(/.test(row.text))) add("ui.shell.submenu", rows[0] ?? { file, line: 1 }, `${name} lists the pages of the open app with SpacePages`)
  }
  if (!block("registry.contract", "SpaceContents").some(row => /^\s+SpacePages\(/.test(row.text))) add("ui.shell.submenu", { file: "registry.contract", line: 1 }, "SpaceContents lists the pages of the open app with SpacePages")
  for (const row of lines) if (/\bTileMark\(/.test(row.text) && !/\bTileMark\(page=tileOf\(/.test(row.text)) add("ui.shell.app_tile", row, "a tile is an app, never a page or a space")
  for (const row of lines)
    if (/^\s+scroll .*\bbackground-color=/.test(row.text) && /\bflex=1\b/.test(row.text) && files[row.file]!.includes("PageHead("))
      add("ui.shell.ground", row, "use PageGround; a scroll area with its own background leaves a hole in the island's round corner")
  const roots = new Set(["FrameSpaces", "SpaceStrip"].flatMap(name => block("registry.contract", name)).map(row => row.line))
  for (const row of lines) {
    if (/\bPillSwitch\(/.test(row.text) && pages.test(row.text) && !(row.file === "registry.contract" && roots.has(row.line)))
      add("ui.shell.submenu", row, "pages and apps are in the sidebar; a switch only changes the view of the same records")
    if (/^\s+FrameSpaces\(/.test(row.text)) add("ui.shell.submenu", row, "Work and Studio share the sidebar and need no second app switch")
  }

  for (const name of ["SpaceRail", "MobileBar"]) for (const row of block("registry.contract", name)) {
    const room = /\btileSlots\([^,]+, [^,]+, (\d+)\)/.exec(row.text)
    if (room && Number(room[1]) > slots) add("ui.shell.tile_name", row, `at most ${slots} app tiles`)
    if (/^\s+text appName\(slot\)/.test(row.text) && cut.test(row.text)) add("ui.shell.tile_name", row, "an app name is never cut")
  }
  return faults
}

if (import.meta.main) {
  const dir = join(resolve(import.meta.dir, ".."), "exact")
  const files = Object.fromEntries(readdirSync(dir).filter(file => file.endsWith(".contract")).map(file => [file, readFileSync(join(dir, file), "utf8")]))
  const faults = shellFaults(files, readFileSync(join(dir, "app.forma"), "utf8"))
  for (const fault of faults) console.error(`${fault.file}:${fault.line} ${fault.rule}: ${fault.say}`)
  if (faults.length) process.exit(1)
  console.log(`shell: ${Object.keys(files).length} contracts, one header row, pages in the sidebar, full pills`)
}
