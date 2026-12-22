import { expect, test } from "bun:test"
import { fileItem, fileItems, fileSize } from "../exact/file-preview.ts"

const photo = { id: "a", name: "Crate.png", kind: "image" as const, size: 1_240_000, preview: "/files/a/small", original: "/files/a", readable: true }

test("a file the reader may not open leaves nothing behind", () => {
  expect(fileItem({ ...photo, readable: false })).toBeNull()
  expect(fileItems([{ ...photo, readable: false }, photo]).map(file => file.id)).toEqual(["a"])
  expect(fileItems()).toEqual([])
})

test("only this site's own paths are ever loaded or linked", () => {
  for (const path of ["https://elsewhere.example/a.png", "//elsewhere.example/a.png", "javascript:alert(1)", "/a\\b", "data:image/png;base64,AA"])
    expect(fileItem({ ...photo, preview: path, original: path })).toMatchObject({ preview: "", original: "" })
  expect(fileItem(photo)).toEqual({ id: "a", name: "Crate.png", kind: "image", size: "\u20661.2\u00a0MB\u2069", preview: "/files/a/small", original: "/files/a" })
})

test("a size is short and an unknown size stays blank", () => {
  expect([0, 999, 24_000, 5_000_000_000].map(bytes => fileSize(bytes).replace(/[\u2066\u2069]/g, "").replace("\u00a0", " "))).toEqual(["0 B", "999 B", "24 KB", "5 GB"])
  expect([fileSize(undefined), fileSize(-1), fileSize(1.5)]).toEqual(["", "", ""])
})
