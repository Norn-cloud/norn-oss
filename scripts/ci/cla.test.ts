import { test } from "bun:test"
import assert from "node:assert/strict"
import { join } from "node:path"
import { existsSync, readFileSync } from "../../tools/norn-ts/src/file-system.ts"
import { Schema } from "../../tools/norn-ts/test/property.ts"
import { Effect, currentEnv, withTempDir, writeFileText } from "./lib/runtime.ts"

const Workflow = Schema.Struct({
  jobs: Schema.Struct({
    check: Schema.Struct({
      permissions: Schema.Record(Schema.String, Schema.String),
      steps: Schema.Array(
        Schema.Struct({
          env: Schema.Record(Schema.String, Schema.String),
          run: Schema.String,
        }),
      ),
    }),
    record: Schema.Struct({
      permissions: Schema.Record(Schema.String, Schema.String),
    }),
  }),
})

const text = readFileSync(join(import.meta.dir, "../../.github/workflows/cla.yml"), "utf8")
const workflow = Schema.decodeUnknownSync(Workflow)(Bun.YAML.parse(text))
const checkStep = workflow.jobs.check.steps[0]
const step = checkStep?.run ?? ""
const line = "I have read the Norn CLA v1 and agree to its applicable individual and corporate terms."
const unlinkedError = "a commit has no GitHub account as its author or co-author"
const signatures = btoa(JSON.stringify({ signedContributors: [{ name: "signed" }, { name: "signed-broken" }] }))
const defaultBaseSha = "1".repeat(40)
const defaultHeadSha = "2".repeat(40)

const bash = existsSync("/bin/bash")
  ? "/bin/bash"
  : existsSync("C:\\Program Files\\Git\\bin\\bash.exe")
    ? "C:\\Program Files\\Git\\bin\\bash.exe"
    : (Bun.which("bash") ?? "/bin/bash")

const baseEnv = currentEnv()
const hostPath = baseEnv["PATH"] ?? baseEnv["Path"] ?? ""

const api = `git() {
  if [ "\${ALLOW_GIT:-0}" != 1 ]; then
    echo "UNEXPECTED_GIT_CALL:$*" >&2
    return 99
  fi
  case "$*" in
    *"$GH_TOKEN"*)
      echo "TOKEN_LEAKED_IN_GIT_ARGV" >&2
      return 98
      ;;
  esac
  if [ "$1" = -C ]; then
    shift 2
  else
    return 1
  fi
  case "$1" in
    init)
      [ "$2" = --quiet ] || return 1
      return 0
      ;;
    remote)
      [ "$2" = add ] && [ "$3" = origin ] && [ "$4" = "https://github.com/owner/repository.git" ] || return 1
      return 0
      ;;
    fetch)
      expected_auth="AUTHORIZATION: basic $(printf 'x-access-token:%s' "$GH_TOKEN" | base64 | tr -d '\\r\\n')"
      [ "\${GIT_TERMINAL_PROMPT:-}" = 0 ] || return 1
      [ "\${GIT_CONFIG_COUNT:-}" = 1 ] || return 1
      [ "\${GIT_CONFIG_KEY_0:-}" = "http.https://github.com/.extraheader" ] || return 1
      [ "\${GIT_CONFIG_VALUE_0:-}" = "$expected_auth" ] || return 1
      [ "$2" = --quiet ] && [ "$3" = --filter=blob:none ] && [ "$4" = --no-tags ] && [ "$5" = origin ] || return 1
      case "$6" in
        "$BASE_SHA"|"refs/pull/7/head") return 0 ;;
        *) return 1 ;;
      esac
      ;;
    rev-parse)
      [ "$2" = --verify ] || return 1
      case "$3" in
        "$BASE_SHA^{commit}")
          printf '%s\\n' "$BASE_SHA"
          return 0
          ;;
        FETCH_HEAD)
          printf '%s\\n' "\${MOCK_FETCHED_HEAD:-$HEAD_SHA}"
          return 0
          ;;
        *) return 1 ;;
      esac
      ;;
    rev-list)
      [ "$2" = "$BASE_SHA..$HEAD_SHA" ] && [ "$3" = -- ] || return 1
      cat "$REV_LIST_FILE"
      return 0
      ;;
    *) return 1 ;;
  esac
}
gh() {
  if [ "$1" = api ] && [ "\${2:-}" = "repos/owner/repository/contents/signatures/cla-v1.json?ref=cla-signatures" ]; then
    printf '%s\\n' "$SIGNED"
    return 0
  fi
  if [ "$1" = api ] && [ "\${2:-}" = graphql ]; then
    shift 2
    paginate=0
    slurp=0
    owner_val=""
    name_val=""
    number_val=""
    query_val=""
    while [ "$#" -gt 0 ]; do
      case "$1" in
        --paginate) paginate=1; shift ;;
        --slurp) slurp=1; shift ;;
        -f)
          case "$2" in
            owner=*) owner_val=\${2#owner=} ;;
            name=*) name_val=\${2#name=} ;;
            query=*) query_val=\${2#query=} ;;
            *) return 1 ;;
          esac
          shift 2 ;;
        -F)
          case "$2" in
            number=*) number_val=\${2#number=} ;;
            *) return 1 ;;
          esac
          shift 2 ;;
        *) return 1 ;;
      esac
    done
    [ "$owner_val" = "owner" ] || return 1
    [ "$name_val" = "repository" ] || return 1
    if [ "$paginate" = 1 ] || [ "$slurp" = 1 ]; then
      [ "$paginate" = 1 ] || return 1
      [ "$slurp" = 1 ] || return 1
      [ "$number_val" = "7" ] || return 1
      case "$query_val" in
        *'$owner'*'$name'*'$number'*'$endCursor'*) ;;
        *) return 1 ;;
      esac
      [ "\${PAGES_UNAVAILABLE:-0}" = 0 ] || return 1
      cat "$PAGES_FILE"
      return 0
    fi
    [ -z "$number_val" ] || return 1
    [ -n "\${BATCH_COMMITS_FILE:-}" ] || return 1
    BATCH_QUERY="$query_val" node -e '
      const fs = require("node:fs")
      const query = process.env.BATCH_QUERY || ""
      if (!query.includes("query($owner: String!, $name: String!)") || !query.includes("repository(owner: $owner, name: $name)")) {
        process.exit(1)
      }
      const matches = Array.from(query.matchAll(/c(\\d+): object\\(oid: "([0-9a-f]{40})"\\)/g))
      if (matches.length === 0 || matches.length > 50) process.exit(1)
      const store = JSON.parse(fs.readFileSync(process.env.BATCH_COMMITS_FILE, "utf8"))
      if (store.__errors) {
        process.stdout.write(JSON.stringify({ errors: store.__errors }))
        process.exit(0)
      }
      const repo = {}
      for (let i = 0; i < matches.length; i++) {
        if (Number(matches[i][1]) !== i) process.exit(1)
        const oid = matches[i][2]
        repo["c" + i] = Object.prototype.hasOwnProperty.call(store, oid) ? store[oid] : null
      }
      process.stdout.write(JSON.stringify({ data: { repository: repo } }))
    '
    return $?
  fi
  case "$*" in
    "api repos/owner/repository/collaborators/admin/permission --jq .permission") echo admin ;;
    "api repos/owner/repository/collaborators/maintainer/permission --jq .permission") echo maintain ;;
    "api repos/owner/repository/collaborators/writer/permission --jq .permission") echo write ;;
    "api repos/owner/repository/collaborators/broken/permission --jq .permission" | "api repos/owner/repository/collaborators/signed-broken/permission --jq .permission") echo write; return 1 ;;
    "api repos/owner/repository/collaborators/"*"[bot]/permission --jq .permission" | "api repos/owner/repository/collaborators/"*".."*"/permission --jq .permission")
      echo "UNEXPECTED_COLLAB_LOOKUP:$*" >&2
      return 99
      ;;
    "api repos/owner/repository/collaborators/"*"/permission --jq .permission") echo read ;;
    *) return 1 ;;
  esac
}
`

interface AuthorEntry {
  readonly user: { readonly login: string | null } | null
}

interface CommitObject {
  readonly oid: string
  readonly authors: {
    readonly totalCount: number
    readonly authorPageInfo?: { readonly hasNextPage: boolean }
    readonly nodes: readonly AuthorEntry[]
  }
}

interface CommitNode {
  readonly commit: CommitObject
}

interface GraphQLPage {
  readonly data?: {
    readonly repository?: {
      readonly pullRequest?: {
        readonly commits?: {
          readonly totalCount: number
          readonly pageInfo: { readonly hasNextPage: boolean; readonly endCursor: string | null }
          readonly nodes: readonly CommitNode[]
        }
      } | null
    } | null
  }
  readonly errors?: readonly { readonly message: string }[]
}

function commitOid(index: number): string {
  return (index + 1).toString(16).padStart(40, "0")
}

function makeCommit(
  index: number,
  authors: readonly (string | null)[],
  overrides?: {
    readonly oid?: string
    readonly totalCount?: number
    readonly hasNextPage?: boolean
    readonly omitAuthorPageInfo?: boolean
  },
): CommitNode {
  return {
    commit: {
      oid: overrides?.oid ?? commitOid(index),
      authors: {
        totalCount: overrides?.totalCount ?? authors.length,
        ...(overrides?.omitAuthorPageInfo ? {} : { authorPageInfo: { hasNextPage: overrides?.hasNextPage ?? false } }),
        nodes: authors.map(login => ({ user: login === null ? null : { login } })),
      },
    },
  }
}

function makePages(
  commits: readonly CommitNode[],
  options?: {
    readonly pageSize?: number
    readonly totalCount?: number
    readonly finalHasNextPage?: boolean
  },
): readonly GraphQLPage[] {
  const pageSize = options?.pageSize ?? 100
  const totalCount = options?.totalCount ?? commits.length
  const finalHasNextPage = options?.finalHasNextPage ?? false
  if (commits.length === 0) {
    return [
      {
        data: {
          repository: {
            pullRequest: {
              commits: {
                totalCount,
                pageInfo: { hasNextPage: finalHasNextPage, endCursor: null },
                nodes: [],
              },
            },
          },
        },
      },
    ]
  }
  const pages: GraphQLPage[] = []
  for (let start = 0; start < commits.length; start += pageSize) {
    const end = Math.min(start + pageSize, commits.length)
    const isLast = end >= commits.length
    pages.push({
      data: {
        repository: {
          pullRequest: {
            commits: {
              totalCount,
              pageInfo: {
                hasNextPage: isLast ? finalHasNextPage : true,
                endCursor: `cursor-${pages.length + 1}`,
              },
              nodes: commits.slice(start, end),
            },
          },
        },
      },
    })
  }
  return pages
}

function batchStoreFromCommits(commits: readonly CommitNode[]): Record<string, CommitObject | null> {
  const store: Record<string, CommitObject | null> = {}
  for (const node of commits) {
    store[node.commit.oid] = node.commit
  }
  return store
}

function runCheck(options: {
  readonly opener: string
  readonly pages: unknown | "unavailable"
  readonly body?: string
  readonly allowlist?: readonly string[]
  readonly commitCount?: string
  readonly event?: string
  readonly repository?: string
  readonly number?: string
  readonly baseSha?: string
  readonly headSha?: string
  readonly ghToken?: string
  readonly allowGit?: boolean
  readonly fetchedHead?: string
  readonly revListOids?: readonly string[]
  readonly batchCommits?: Record<string, unknown>
  readonly ghScript?: string
}) {
  return Effect.runSync(
    withTempDir("norn-cla-test.", dir =>
      Effect.gen(function* () {
        const pagesPath = join(dir, "pages.json")
        const revListPath = join(dir, "rev-list.txt")
        const batchCommitsPath = join(dir, "batch-commits.json")
        const scriptPath = join(dir, "run.sh")
        if (options.pages !== "unavailable") {
          yield* writeFileText(pagesPath, JSON.stringify(options.pages))
        }
        if (options.revListOids !== undefined) {
          yield* writeFileText(revListPath, options.revListOids.join("\n") + "\n")
        }
        if (options.batchCommits !== undefined) {
          yield* writeFileText(batchCommitsPath, JSON.stringify(options.batchCommits))
        }
        yield* writeFileText(scriptPath, (options.ghScript ?? api) + step)
        const env: Record<string, string> = {
          PATH: hostPath,
          ...(baseEnv["SystemRoot"] ? { SystemRoot: baseEnv["SystemRoot"] } : {}),
          GH_TOKEN: options.ghToken ?? "test-token",
          EVENT: options.event ?? "pull_request",
          REPOSITORY: options.repository ?? "owner/repository",
          NUMBER: options.number ?? "7",
          BASE_SHA: options.baseSha ?? defaultBaseSha,
          HEAD_SHA: options.headSha ?? defaultHeadSha,
          OPENER: options.opener,
          BODY: options.body ?? "",
          ALLOWLIST: JSON.stringify(options.allowlist ?? ["allowed"]),
          SIGNED: signatures,
          PAGES_FILE: pagesPath.replaceAll("\\", "/"),
          PAGES_UNAVAILABLE: options.pages === "unavailable" ? "1" : "0",
          ALLOW_GIT: options.allowGit ? "1" : "0",
        }
        if (options.commitCount !== undefined) {
          env["COMMIT_COUNT"] = options.commitCount
        }
        if (options.fetchedHead !== undefined) {
          env["MOCK_FETCHED_HEAD"] = options.fetchedHead
        }
        if (options.revListOids !== undefined) {
          env["REV_LIST_FILE"] = revListPath.replaceAll("\\", "/")
        }
        if (options.batchCommits !== undefined) {
          env["BATCH_COMMITS_FILE"] = batchCommitsPath.replaceAll("\\", "/")
        }
        const result = Bun.spawnSync([bash, scriptPath.replaceAll("\\", "/")], { env })
        const errors = result.stderr.toString()
        assert.equal(errors.includes("UNEXPECTED_GIT_CALL:"), false, errors)
        assert.equal(errors.includes("UNEXPECTED_COLLAB_LOOKUP:"), false, errors)
        assert.equal(errors.includes("TOKEN_LEAKED_IN_GIT_ARGV"), false, errors)
        const refused = Array.from(errors.matchAll(/::error::(\S+) has not signed/g), match => match[1] ?? "")
        for (const login of refused) {
          const advice = login === options.opener ? "add the signing line" : "they sign by merging a pull request of their own"
          assert.ok(errors.includes(`${login} has not signed the Norn CLA v1; ${advice}`), errors)
        }
        return {
          exitCode: result.exitCode,
          passes: result.exitCode === 0,
          refused,
          errors,
          stdout: result.stdout.toString(),
        }
      }),
    ),
  )
}

function check(opener: string, authors: readonly (string | null)[] | "unavailable", body = "") {
  const result = runCheck({
    opener,
    pages: authors === "unavailable" ? "unavailable" : makePages(authors.map((login, index) => makeCommit(index, [login]))),
    body,
    ...(authors === "unavailable" ? {} : { commitCount: String(authors.length) }),
  })
  assert.equal(
    result.errors.includes(unlinkedError),
    authors !== "unavailable" && authors.includes(null),
    result.errors,
  )
  return { passes: result.passes, refused: result.refused }
}

test("workflow contract preserves minimal permissions, env safety, merge_group, and input validation", () => {
  assert.deepEqual(workflow.jobs.check.permissions, {
    contents: "read",
    "pull-requests": "read",
  })
  assert.deepEqual(workflow.jobs.record.permissions, {
    contents: "write",
    "pull-requests": "read",
  })
  assert.equal(checkStep?.env["COMMIT_COUNT"], "${{ github.event.pull_request.commits }}")
  assert.equal(checkStep?.env["BASE_SHA"], "${{ github.event.pull_request.base.sha }}")
  assert.equal(checkStep?.env["HEAD_SHA"], "${{ github.event.pull_request.head.sha }}")
  assert.equal(checkStep?.env["REPOSITORY"], "${{ github.repository }}")
  assert.equal(checkStep?.env["NUMBER"], "${{ github.event.pull_request.number }}")
  assert.equal(step.includes("${{"), false)
  assert.equal(step.includes("/pulls/"), false)
  assert.equal(step.includes("authorPageInfo: pageInfo { hasNextPage }"), true)
  assert.equal(step.includes("^[A-Za-z0-9]([A-Za-z0-9-]{0,38})$"), true)
  assert.equal(step.match(/\bpageInfo\s*\{/g)?.length, 3)

  const mergeGroup = runCheck({
    opener: "",
    pages: "unavailable",
    event: "merge_group",
    repository: "",
    number: "",
    ghScript: "gh() { return 99; }\n",
  })
  assert.equal(mergeGroup.passes, true, mergeGroup.errors)

  for (const badRepo of ["", "only-owner", "a/b/c", "/repo", "owner/", "owner/..", "owner/repo?x=1"]) {
    const res = runCheck({
      opener: "admin",
      pages: makePages([makeCommit(0, ["admin"])]),
      commitCount: "1",
      repository: badRepo,
      ghScript: "gh() { return 99; }\n",
    })
    assert.equal(res.passes, false)
    assert.ok(res.errors.includes("::error::"), res.errors)
  }

  for (const badNumber of ["", "0", "-1", "abc", "@file"]) {
    const res = runCheck({
      opener: "admin",
      pages: makePages([makeCommit(0, ["admin"])]),
      commitCount: "1",
      number: badNumber,
      ghScript: "gh() { return 99; }\n",
    })
    assert.equal(res.passes, false)
    assert.ok(res.errors.includes("::error::"), res.errors)
  }
}, 30_000)

test("every commit author is a collaborator with write access, allowlisted bot, or has signed", () => {
  const passes = { passes: true, refused: [] }
  for (const collaborator of ["admin", "maintainer", "writer"]) {
    assert.deepEqual(check(collaborator, [collaborator]), passes)
    assert.deepEqual(check("signed", ["signed", collaborator]), passes)
    assert.deepEqual(check(collaborator, [collaborator, "signed"]), passes)
    assert.deepEqual(check(collaborator, [collaborator, "reader"]), { passes: false, refused: ["reader"] })
    assert.deepEqual(check("reader", [collaborator]), { passes: false, refused: ["reader"] })
  }
  assert.deepEqual(check("signed", ["allowed"]), passes)
  assert.deepEqual(check("admin", ["admin", "writer", "maintainer"]), passes)
  assert.deepEqual(check("reader", ["reader", "admin"], line), passes)
  assert.deepEqual(check("reader", ["reader", "other"], line), { passes: false, refused: ["other"] })
  assert.deepEqual(check("admin", ["admin", "other"], line), { passes: false, refused: ["other"] })
  assert.deepEqual(check("signed", ["signed-broken"]), passes)
  assert.deepEqual(check("signed", ["broken"]), { passes: false, refused: ["broken"] })
  assert.deepEqual(check("admin", ["admin", null]), { passes: false, refused: [] })
  assert.deepEqual(check("admin", "unavailable"), { passes: false, refused: [] })

  const withoutCommitCount = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["admin"]), makeCommit(1, ["signed"])]),
  })
  assert.equal(withoutCommitCount.passes, true, withoutCommitCount.errors)

  const zeroCommitsAllowed = runCheck({
    opener: "admin",
    pages: makePages([]),
    commitCount: "0",
  })
  assert.equal(zeroCommitsAllowed.passes, true, zeroCommitsAllowed.errors)

  const zeroCommitsUnsignedOpener = runCheck({
    opener: "reader",
    pages: makePages([]),
    commitCount: "0",
  })
  assert.equal(zeroCommitsUnsignedOpener.passes, false)
  assert.deepEqual(zeroCommitsUnsignedOpener.refused, ["reader"])

  const allowlistedBot = runCheck({
    opener: "dependabot[bot]",
    pages: makePages([makeCommit(0, ["dependabot[bot]"])]),
    commitCount: "1",
    allowlist: ["allowed", "dependabot[bot]"],
  })
  assert.equal(allowlistedBot.passes, true, allowlistedBot.errors)

  const unlistedBot = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["dependabot[bot]"])]),
    commitCount: "1",
    allowlist: ["allowed"],
  })
  assert.equal(unlistedBot.passes, false)
  assert.deepEqual(unlistedBot.refused, ["dependabot[bot]"])
}, 30_000)

test("paginates up to 250 commits across multiple GraphQL pages without invoking git", () => {
  const signed250 = Array.from({ length: 250 }, (_, index) => makeCommit(index, [index === 249 ? "signed" : "admin"]))
  const pages250 = makePages(signed250)
  assert.equal(pages250.length, 3)

  const ok = runCheck({
    opener: "admin",
    pages: pages250,
    commitCount: "250",
    allowGit: false,
  })
  assert.equal(ok.passes, true, ok.errors)
  assert.deepEqual(ok.refused, [])

  const unsignedOn250 = Array.from({ length: 250 }, (_, index) => makeCommit(index, [index === 249 ? "other" : "admin"]))
  const refused = runCheck({
    opener: "admin",
    pages: makePages(unsignedOn250),
    commitCount: "250",
    allowGit: false,
  })
  assert.equal(refused.passes, false)
  assert.deepEqual(refused.refused, ["other"])

  const unlinkedOn250 = Array.from({ length: 250 }, (_, index) => makeCommit(index, [index === 249 ? null : "admin"]))
  const unlinked = runCheck({
    opener: "admin",
    pages: makePages(unlinkedOn250),
    commitCount: "250",
    allowGit: false,
  })
  assert.equal(unlinked.passes, false)
  assert.ok(unlinked.errors.includes(unlinkedError), unlinked.errors)
}, 30_000)

test("falls back to treeless git rev-list and batched GraphQL resolution when PullRequest.commits caps at 250", () => {
  const all251Signed = Array.from({ length: 251 }, (_, index) => makeCommit(index, [index === 250 ? "signed" : "admin"]))
  const cappedPages = makePages(all251Signed.slice(0, 250), { totalCount: 251, finalHasNextPage: false })
  assert.equal(cappedPages.length, 3)
  const oids251 = all251Signed.map(node => node.commit.oid)

  const ok = runCheck({
    opener: "admin",
    pages: cappedPages,
    commitCount: "251",
    allowGit: true,
    revListOids: oids251,
    batchCommits: batchStoreFromCommits(all251Signed),
  })
  assert.equal(ok.passes, true, ok.errors)
  assert.deepEqual(ok.refused, [])

  const unsigned251 = all251Signed.map((node, index) => (index === 250 ? makeCommit(index, ["other"]) : node))
  const refusedUnsigned = runCheck({
    opener: "admin",
    pages: cappedPages,
    commitCount: "251",
    allowGit: true,
    revListOids: oids251,
    batchCommits: batchStoreFromCommits(unsigned251),
  })
  assert.equal(refusedUnsigned.passes, false)
  assert.deepEqual(refusedUnsigned.refused, ["other"])

  const coauthor251 = all251Signed.map((node, index) => (index === 250 ? makeCommit(index, ["admin", "other"]) : node))
  const refusedCoauthor = runCheck({
    opener: "admin",
    pages: cappedPages,
    commitCount: "251",
    allowGit: true,
    revListOids: oids251,
    batchCommits: batchStoreFromCommits(coauthor251),
  })
  assert.equal(refusedCoauthor.passes, false)
  assert.deepEqual(refusedCoauthor.refused, ["other"])

  const unlinked251 = all251Signed.map((node, index) => (index === 250 ? makeCommit(index, [null]) : node))
  const refusedUnlinked = runCheck({
    opener: "admin",
    pages: cappedPages,
    commitCount: "251",
    allowGit: true,
    revListOids: oids251,
    batchCommits: batchStoreFromCommits(unlinked251),
  })
  assert.equal(refusedUnlinked.passes, false)
  assert.ok(refusedUnlinked.errors.includes(unlinkedError), refusedUnlinked.errors)

  const driftedHead = runCheck({
    opener: "admin",
    pages: cappedPages,
    commitCount: "251",
    allowGit: true,
    fetchedHead: "f".repeat(40),
    revListOids: oids251,
    batchCommits: batchStoreFromCommits(all251Signed),
  })
  assert.equal(driftedHead.passes, false)
  assert.ok(driftedHead.errors.includes("head drifted"), driftedHead.errors)

  const revListMismatch = runCheck({
    opener: "admin",
    pages: cappedPages,
    commitCount: "251",
    allowGit: true,
    revListOids: oids251.slice(0, 250),
    batchCommits: batchStoreFromCommits(all251Signed),
  })
  assert.equal(revListMismatch.passes, false)
  assert.ok(revListMismatch.errors.includes("git rev-list commit count mismatch"), revListMismatch.errors)

  const nullObjectStore = batchStoreFromCommits(all251Signed)
  nullObjectStore[oids251[250]!] = null
  const nullObject = runCheck({
    opener: "admin",
    pages: cappedPages,
    commitCount: "251",
    allowGit: true,
    revListOids: oids251,
    batchCommits: nullObjectStore,
  })
  assert.equal(nullObject.passes, false)
  assert.ok(nullObject.errors.includes("missing or mismatched commit"), nullObject.errors)

  const mismatchedOidStore = batchStoreFromCommits(all251Signed)
  mismatchedOidStore[oids251[250]!] = makeCommit(250, ["signed"], { oid: "e".repeat(40) }).commit
  const mismatchedOid = runCheck({
    opener: "admin",
    pages: cappedPages,
    commitCount: "251",
    allowGit: true,
    revListOids: oids251,
    batchCommits: mismatchedOidStore,
  })
  assert.equal(mismatchedOid.passes, false)
  assert.ok(mismatchedOid.errors.includes("missing or mismatched commit"), mismatchedOid.errors)

  const truncatedAuthorsStore = batchStoreFromCommits(all251Signed)
  truncatedAuthorsStore[oids251[250]!] = makeCommit(250, ["signed"], { totalCount: 1, hasNextPage: true }).commit
  const truncatedAuthors = runCheck({
    opener: "admin",
    pages: cappedPages,
    commitCount: "251",
    allowGit: true,
    revListOids: oids251,
    batchCommits: truncatedAuthorsStore,
  })
  assert.equal(truncatedAuthors.passes, false)
  assert.ok(truncatedAuthors.errors.includes("author pagination was truncated"), truncatedAuthors.errors)

  const batchErrors = runCheck({
    opener: "admin",
    pages: cappedPages,
    commitCount: "251",
    allowGit: true,
    revListOids: oids251,
    batchCommits: { __errors: [{ message: "batch error" }] },
  })
  assert.equal(batchErrors.passes, false)
  assert.ok(batchErrors.errors.includes("GraphQL returned errors"), batchErrors.errors)

  const badBaseSha = runCheck({
    opener: "admin",
    pages: cappedPages,
    commitCount: "251",
    baseSha: "not-a-sha",
    allowGit: false,
  })
  assert.equal(badBaseSha.passes, false)
  assert.ok(badBaseSha.errors.includes("BASE_SHA"), badBaseSha.errors)
}, 30_000)

test("enforces CLA on all commit co-authors including signed, unsigned, and unlinked entries", () => {
  const signedCoauthor = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["admin", "signed", "allowed"])]),
    commitCount: "1",
  })
  assert.equal(signedCoauthor.passes, true, signedCoauthor.errors)

  const openerCoauthorSigns = runCheck({
    opener: "reader",
    pages: makePages([makeCommit(0, ["admin", "reader"])]),
    commitCount: "1",
    body: line,
  })
  assert.equal(openerCoauthorSigns.passes, true, openerCoauthorSigns.errors)

  const unsignedCoauthor = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["admin", "other"])]),
    commitCount: "1",
  })
  assert.equal(unsignedCoauthor.passes, false)
  assert.deepEqual(unsignedCoauthor.refused, ["other"])

  const openerCannotSignForCoauthor = runCheck({
    opener: "reader",
    pages: makePages([makeCommit(0, ["admin", "other"])]),
    commitCount: "1",
    body: line,
  })
  assert.equal(openerCannotSignForCoauthor.passes, false)
  assert.deepEqual(openerCannotSignForCoauthor.refused, ["other"])

  const unlinkedCoauthor = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["admin", null])]),
    commitCount: "1",
  })
  assert.equal(unlinkedCoauthor.passes, false)
  assert.ok(unlinkedCoauthor.errors.includes(unlinkedError), unlinkedCoauthor.errors)

  const emptyLoginCoauthor = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["admin", ""])]),
    commitCount: "1",
  })
  assert.equal(emptyLoginCoauthor.passes, false)
  assert.ok(emptyLoginCoauthor.errors.includes(unlinkedError), emptyLoginCoauthor.errors)

  const mixedFailures = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["admin", "other", null])]),
    commitCount: "1",
  })
  assert.equal(mixedFailures.passes, false)
  assert.deepEqual(mixedFailures.refused, ["other"])
  assert.ok(mixedFailures.errors.includes(unlinkedError), mixedFailures.errors)

  const newlineLogin = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["admin", "signed\nother"])]),
    commitCount: "1",
  })
  assert.equal(newlineLogin.passes, false)
  assert.ok(newlineLogin.errors.includes(unlinkedError), newlineLogin.errors)

  const traversalLogin = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["admin", "../admin"])]),
    commitCount: "1",
  })
  assert.equal(traversalLogin.passes, false)
  assert.deepEqual(traversalLogin.refused, ["../admin"])
}, 30_000)

test("fails closed on truncated pagination, count mismatches, malformed pages, and incomplete or empty commit authors", () => {
  const truncatedPages = makePages(
    Array.from({ length: 100 }, (_, index) => makeCommit(index, ["admin"])),
    { totalCount: 251, finalHasNextPage: true },
  )
  const truncated = runCheck({
    opener: "admin",
    pages: truncatedPages,
    commitCount: "251",
    allowGit: false,
  })
  assert.equal(truncated.passes, false)
  assert.ok(truncated.errors.includes("::error::"), truncated.errors)

  const unexpectedShortOver250 = runCheck({
    opener: "admin",
    pages: makePages(
      Array.from({ length: 100 }, (_, index) => makeCommit(index, ["admin"])),
      { totalCount: 251, finalHasNextPage: false },
    ),
    commitCount: "251",
    allowGit: false,
  })
  assert.equal(unexpectedShortOver250.passes, false)
  assert.ok(unexpectedShortOver250.errors.includes("incomplete commit list"), unexpectedShortOver250.errors)

  const trailingHasNextPage = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["admin"])], { totalCount: 1, finalHasNextPage: true }),
    commitCount: "1",
  })
  assert.equal(trailingHasNextPage.passes, false)
  assert.ok(trailingHasNextPage.errors.includes("truncated"), trailingHasNextPage.errors)

  const commitCountMismatch = runCheck({
    opener: "admin",
    pages: makePages(Array.from({ length: 250 }, (_, index) => makeCommit(index, ["admin"]))),
    commitCount: "251",
    allowGit: false,
  })
  assert.equal(commitCountMismatch.passes, false)
  assert.ok(commitCountMismatch.errors.includes("commit count mismatch"), commitCountMismatch.errors)

  for (const badCount of ["abc", " ", "-1"]) {
    const res = runCheck({
      opener: "admin",
      pages: makePages([makeCommit(0, ["admin"])]),
      commitCount: badCount,
    })
    assert.equal(res.passes, false)
    assert.ok(res.errors.includes("COMMIT_COUNT"), res.errors)
  }

  const totalCountMismatch = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["admin"]), makeCommit(1, ["admin"])], { totalCount: 3 }),
    commitCount: "3",
    allowGit: false,
  })
  assert.equal(totalCountMismatch.passes, false)
  assert.ok(totalCountMismatch.errors.includes("incomplete commit list"), totalCountMismatch.errors)

  const driftedPages: readonly GraphQLPage[] = [
    {
      data: {
        repository: {
          pullRequest: {
            commits: {
              totalCount: 2,
              pageInfo: { hasNextPage: true, endCursor: "cursor-1" },
              nodes: [makeCommit(0, ["admin"])],
            },
          },
        },
      },
    },
    {
      data: {
        repository: {
          pullRequest: {
            commits: {
              totalCount: 3,
              pageInfo: { hasNextPage: false, endCursor: "cursor-2" },
              nodes: [makeCommit(1, ["admin"])],
            },
          },
        },
      },
    },
  ]
  const drifted = runCheck({ opener: "admin", pages: driftedPages, commitCount: "2" })
  assert.equal(drifted.passes, false)
  assert.ok(drifted.errors.includes("changed during pagination"), drifted.errors)

  const duplicateOids = runCheck({
    opener: "admin",
    pages: makePages([
      makeCommit(0, ["admin"], { oid: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }),
      makeCommit(1, ["admin"], { oid: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }),
    ]),
    commitCount: "2",
  })
  assert.equal(duplicateOids.passes, false)
  assert.ok(duplicateOids.errors.includes("duplicate commit"), duplicateOids.errors)

  const prematureStop: readonly GraphQLPage[] = [
    {
      data: {
        repository: {
          pullRequest: {
            commits: {
              totalCount: 2,
              pageInfo: { hasNextPage: false, endCursor: "cursor-1" },
              nodes: [makeCommit(0, ["admin"])],
            },
          },
        },
      },
    },
    {
      data: {
        repository: {
          pullRequest: {
            commits: {
              totalCount: 2,
              pageInfo: { hasNextPage: false, endCursor: "cursor-2" },
              nodes: [makeCommit(1, ["admin"])],
            },
          },
        },
      },
    },
  ]
  const badMiddle = runCheck({ opener: "admin", pages: prematureStop, commitCount: "2" })
  assert.equal(badMiddle.passes, false)
  assert.ok(badMiddle.errors.includes("::error::"), badMiddle.errors)

  const graphqlErrors = runCheck({
    opener: "admin",
    pages: [{ errors: [{ message: "rate limited" }] }],
    commitCount: "1",
  })
  assert.equal(graphqlErrors.passes, false)
  assert.ok(graphqlErrors.errors.includes("GraphQL returned errors"), graphqlErrors.errors)

  for (const invalidPayload of [[], [{}], [{ data: { repository: { pullRequest: null } } }]]) {
    const res = runCheck({ opener: "admin", pages: invalidPayload, commitCount: "1" })
    assert.equal(res.passes, false)
    assert.ok(res.errors.includes("::error::"), res.errors)
  }

  const authorsHasNextPage = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["admin"], { totalCount: 1, hasNextPage: true })]),
    commitCount: "1",
  })
  assert.equal(authorsHasNextPage.passes, false)
  assert.ok(authorsHasNextPage.errors.includes("author pagination was truncated"), authorsHasNextPage.errors)

  const over100Authors = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["admin"], { totalCount: 101, hasNextPage: true })]),
    commitCount: "1",
  })
  assert.equal(over100Authors.passes, false)
  assert.ok(over100Authors.errors.includes("incomplete author list"), over100Authors.errors)

  const missingAuthorPageInfo = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["admin"], { omitAuthorPageInfo: true })]),
    commitCount: "1",
  })
  assert.equal(missingAuthorPageInfo.passes, false)
  assert.ok(missingAuthorPageInfo.errors.includes("author pagination was truncated"), missingAuthorPageInfo.errors)

  const incompleteAuthors = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["admin"], { totalCount: 2, hasNextPage: false })]),
    commitCount: "1",
  })
  assert.equal(incompleteAuthors.passes, false)
  assert.ok(incompleteAuthors.errors.includes("incomplete author list"), incompleteAuthors.errors)

  const zeroAuthors = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, [], { totalCount: 0, hasNextPage: false })]),
    commitCount: "1",
  })
  assert.equal(zeroAuthors.passes, false)
  assert.ok(zeroAuthors.errors.includes("has no authors"), zeroAuthors.errors)

  const truncatedWithoutCommitCount = runCheck({
    opener: "admin",
    pages: makePages([makeCommit(0, ["admin"])], { totalCount: 2, finalHasNextPage: true }),
  })
  assert.equal(truncatedWithoutCommitCount.passes, false)
  assert.ok(truncatedWithoutCommitCount.errors.includes("truncated"), truncatedWithoutCommitCount.errors)

  for (const badOpener of ["", "?", "admin\nother"]) {
    const res = runCheck({
      opener: badOpener,
      pages: makePages([makeCommit(0, ["admin"])]),
      commitCount: "1",
    })
    assert.equal(res.passes, false)
    assert.ok(res.errors.includes("opener"), res.errors)
  }
}, 30_000)
