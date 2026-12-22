import { expect, test } from "bun:test"
import { markErrors, ownMarks } from "../scripts/check-identity.ts"

const none = { initials: {}, icon: {}, tone: {} }

test("a screen that makes its own initials, icon or tone is refused", () => {
  const found = ownMarks({
    "exact/a.ts": "const x = recordInitials(name)\nconst y = names.map(part => part[0]).join(\"\")",
    "exact/b.contract": "      text item.initials font=\"type.strong\"",
    "scripts/c.ts": "const tone = tones[index % tones.length]",
    "exact/d.ts": "const icon = distinctIcons(tiles)",
    "exact/identity.ts": "recordInitials(name)",
    "exact/e.contract": "Identity(mark=item.mark, size=\"row\")",
  })
  expect(found.map(item => item.part + " " + item.file + ":" + item.line)).toEqual([
    "initials exact/a.ts:1", "initials exact/a.ts:2", "initials exact/b.contract:1", "tone scripts/c.ts:1", "icon exact/d.ts:1"])
  expect(markErrors(found, none)).toHaveLength(4)
})

test("the list of old places only shrinks", () => {
  const found = ownMarks({ "exact/a.ts": "recordInitials(name)" })
  const one = { ...none, initials: { "exact/a.ts": 1 } }, two = { ...none, initials: { "exact/a.ts": 2 } }
  expect(markErrors(found, one, one)).toEqual([])
  expect(markErrors(found, two, two)).toHaveLength(1)
  expect(markErrors(found, one, none)).toHaveLength(1)
})
