import { test } from "bun:test"
import assert from "node:assert/strict"
import { join } from "node:path"
import { readFileSync } from "../../tools/norn-ts/src/file-system.ts"
import { Schema } from "../../tools/norn-ts/test/property.ts"
import { currentEnv } from "./lib/runtime.ts"

const Workflow = Schema.Struct({
  jobs: Schema.Struct({
    check: Schema.Struct({ steps: Schema.Array(Schema.Struct({ run: Schema.String })) }),
  }),
})
const text = readFileSync(join(import.meta.dir, "../../.github/workflows/cla.yml"), "utf8")
const step = Schema.decodeUnknownSync(Workflow)(Bun.YAML.parse(text)).jobs.check.steps[0]?.run ?? ""
const line = "I have read the Norn CLA v1 and agree to its applicable individual and corporate terms."
const signatures = btoa(JSON.stringify({ signedContributors: [{ name: "signed" }, { name: "signed-broken" }] }))
const api = `gh() {
  case "$*" in
    *"/collaborators/admin/permission "*) echo admin ;;
    *"/collaborators/maintainer/permission "*) echo maintain ;;
    *"/collaborators/writer/permission "*) echo write ;;
    *"/collaborators/broken/permission "* | *"/collaborators/signed-broken/permission "*) echo write; return 1 ;;
    *"/collaborators/"*"/permission "*) echo read ;;
    *"/contents/signatures/cla-v1.json?ref=cla-signatures "*) echo "$SIGNED" ;;
    *"/pulls/7/commits "*) [ "$AUTHORS" != unavailable ] || return 1; case "$*" in *--paginate*) printf '%s' "$AUTHORS" ;; *) head -n 1 <<< "$AUTHORS" ;; esac ;;
    *) return 1 ;;
  esac
}
`

function check(opener: string, authors: readonly string[] | "unavailable", body = "") {
  const result = Bun.spawnSync(["/bin/bash", "-c", api + step], {
    env: {
      PATH: currentEnv()["PATH"] ?? "",
      EVENT: "pull_request",
      REPOSITORY: "owner/repository",
      NUMBER: "7",
      OPENER: opener,
      BODY: body,
      ALLOWLIST: '["allowed"]',
      SIGNED: signatures,
      AUTHORS: authors === "unavailable" ? authors : authors.map(author => author + "\n").join(""),
    },
  })
  const refused = Array.from(result.stderr.toString().matchAll(/::error::(\S+) has not signed/g), match => match[1])
  return { passes: result.exitCode === 0, refused }
}

test("every commit author is a collaborator with write access or has signed", () => {
  const passes = { passes: true, refused: [] }
  for (const collaborator of ["admin", "maintainer", "writer"]) {
    assert.deepEqual(check(collaborator, [collaborator]), passes)
    assert.deepEqual(check("signed", ["signed", collaborator]), passes)
    assert.deepEqual(check(collaborator, [collaborator, "signed"]), passes)
    assert.deepEqual(check(collaborator, [collaborator, "reader"]), { passes: false, refused: ["reader"] })
    assert.deepEqual(check("reader", [collaborator]), { passes: false, refused: ["reader"] })
  }
  assert.deepEqual(check("signed", ["allowed"]), passes)
  assert.deepEqual(check("reader", ["reader", "admin"], line), passes)
  assert.deepEqual(check("reader", ["reader", "other"], line), { passes: false, refused: ["other"] })
  assert.deepEqual(check("admin", ["admin", "other"], line), { passes: false, refused: ["other"] })
  assert.deepEqual(check("signed", ["signed-broken"]), passes)
  assert.deepEqual(check("signed", ["broken"]), { passes: false, refused: ["broken"] })
  assert.deepEqual(check("admin", ["admin", "?"]), { passes: false, refused: [] })
  assert.deepEqual(check("admin", "unavailable"), { passes: false, refused: [] })
})
