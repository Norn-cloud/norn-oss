import { expect, test } from "bun:test"
import { refusal } from "../scripts/screen-admission.ts"

test("a native refusal says why", () => {
  expect(refusal('{"ok":false,"code":"cli.usage_or_io","message":"web/app.js: project source exceeds the UI scan node limit"}\n',"norn: web/app.js: project source exceeds the UI scan node limit\n"))
    .toBe(": web/app.js: project source exceeds the UI scan node limit")
  expect(refusal('{"ok":false,"diagnostics":[{"code":"NORN-V2-NAME","message":"declared twice"}]}',"")).toBe(": declared twice")
  expect(refusal("","norn: refused (3) studio.stale: newer revision exists\n")).toBe(" (studio.stale): refused (3) studio.stale: newer revision exists")
  expect(refusal("","")).toBe("")
})
