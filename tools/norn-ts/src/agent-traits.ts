import { Array } from "effect"
/** One single-rule instruction a coding agent loads from `.agents/traits/`. */
interface AgentTrait {
  readonly id: string
  readonly summary: string
  readonly rule: string
  readonly do: ReadonlyArray<string>
  readonly avoid: ReadonlyArray<string>
  readonly verify: ReadonlyArray<string>
  readonly enforcement?: string
}

const AGENT_TRAITS: ReadonlyArray<AgentTrait> = [
  {
    id: "declarative-ir",
    summary: "Author typed definitions; IR and typed clients are compiled, never hand-edited.",
    rule: "Every object, action, law and label is a typed builder call that the compiler lowers to canonical JSON IR.",
    do: [
      "In `@norn/authoring/v2` modules (typed Core / `norn-core/1`), import only from `@norn/authoring/v2` and use `Norn` (`domain`, `object`, `action`, `rule`, `law`, `affine`, `access`, `declassify`, `view`, `ledger`, `noOverlap`, `refusal`, `setting`, `lexicon`), `T`, and `E`.",
      "In `@norn/authoring` modules (the starter profile), declare `const domain = Norn.domain({ version })` and build with `domain.type`, `domain.action`, `domain.upsertAction` and `domain.access`, or top-level `Norn.type`, `Norn.object`, `Norn.action`, `Norn.law` and `Norn.labels`.",
      "Keep definitions declarative: the compiler reads their syntax, so runtime callbacks and computed builder arguments do not survive extraction.",
      "Compile with `norn compile src --out .norn/ir.json` (add `--client-out generated/norn.ts` for v2 typed clients, or use `norn-ts codegen --ts .norn/ir.json` for `@norn/sdk` types).",
    ],
    avoid: [
      "Editing generated IR or clients by hand; change the definition and regenerate.",
      "Minting brands, ids or proofs by cast; they come only from checked SDK calls.",
    ],
    verify: ["norn check --source src"],
  },
  {
    id: "lexicon-not-locale-maps",
    summary: "User-facing text lives in Norn labels/lexicons, never in `{ en, ar }` maps in code.",
    rule: "Translations are checked data: definition `label` fields, `@norn/authoring` `Norn.labels`, or `@norn/authoring/v2` `Norn.lexicon(...)` synced with `norn i18n`, so `requiredLocales` and review are enforced.",
    do: [
      "Put `label`, `localizedDescription`, `propertyLabels` and `valueLabels` on the `domain.type` or `Norn.type` they name.",
      "Collect shared strings in `Norn.labels({ id, title, version, requiredLocales, types, actions })` (`@norn/authoring`) or `Norn.lexicon(...)` (`@norn/authoring/v2`). For shared label constants, use `Norn.LocaleText` in v1 or `import type { LocaleText } from \"@norn/authoring/v2\"` in v2.",
      "List machine-proposed locales in `needsReview` until a person has read them; a required locale with no label reports `labels.lint.missing_label`.",
    ],
    avoid: [
      "`const text = { en: ..., ar: ... }[locale]`, locale maps returned from functions, locale `switch` statements, or per-locale JSON beside the definitions.",
    ],
    verify: ["norn check --source src"],
  },
  {
    id: "fail-closed-access-and-lifecycles",
    summary: "Grant every read and reveal explicitly, end every lifecycle, and record exceptions as IR waivers.",
    rule: "Anything not granted is refused; anything not terminal is unfinished; anything waived is written in the definition with a reason.",
    do: [
      "In `@norn/authoring`, grant reads with `norn.read` rules in `Norn.access` or a `Norn.object` `security.allow`, scoped by dimensions, and reveal marked fields only through `norn.reveal` rules.",
      "In `@norn/authoring/v2`, reveal marked fields only through `Norn.access({ reveal })` and release them only through `Norn.declassify`.",
      "Give every lifecycle named transitions and at least one `terminal` (or `final`) state.",
      "State intentional exceptions as `acknowledge: [{ rule, subject, reason }]` or `distinctFrom: [{ target, reason }]` so reviewers see them in IR.",
    ],
    avoid: [
      "Wildcard roles, allow-all fallbacks, or continuing after an authorization refusal.",
      "Explaining an exception only in a comment, a commit message or CI configuration.",
    ],
    verify: ["norn check --source src", "mkdir -p .norn && norn compile src --out .norn/ir.json", "norn explain outline --defs .norn/ir.json"],
  },
  {
    id: "zero-ci-local-verify",
    summary: "Verify on the machine or in the browser with the `norn` CLI; downstream apps carry no CI.",
    rule: "The checker that admits a change runs locally, so a passing local check is the evidence.",
    do: [
      "Run `norn fmt --check src`, `norn check --source src` (add `--foundation` or `--base` for base packs) and `norn explain outline --defs .norn/ir.json` before declaring a change done.",
      "Manage locked upstream packs with `norn add <pack> --from <repo>` and `norn pack diff|update <pack>`.",
      "Exercise behaviour with `norn test --source src <scenarios>` and bounded exploration with `norn test --source src --explore <target>`.",
      "Report evidence at the strength the run established: admitted, scenario-tested or explored.",
    ],
    avoid: [
      "Adding `.github/workflows/` or other CI files; `norn-ts init` refuses `.github` paths.",
    ],
    verify: ["norn fmt --check src", "norn check --source src", "norn test --source src --explore coverage"],
  },
  {
    id: "no-ts-slop",
    summary: "Decode with Effect Schema and keep every type and failure visible.",
    rule: "Untrusted values are decoded, unknowns are narrowed, and every caught error is handled or rethrown.",
    do: [
      "Decode external input with `Schema.decodeUnknownSync` (or its Effect form) and narrow `unknown` before use.",
      "Pass optional values straight to the builder or model them with `Schema.optional`.",
      "Handle, rethrow or return a typed refusal from every `catch`; say why when dropping an error is safe.",
    ],
    avoid: [
      "`as any`, `: any` and `as unknown as T` casts.",
      "`@ts-ignore`, `@ts-nocheck`, `@ts-expect-error` and lint-disable comments.",
      "Empty `catch {}` blocks and `...(cond ? x : {})` spreads.",
    ],
    verify: ["norn fmt --check src", "norn check --source src"],
    enforcement: "`tsconfig.json` extends `@norn/cli/tsconfig.authoring.json` (`strict: true`). `norn check --source src` checks every module against the pinned authoring profile, and in `@norn/authoring/v2` modules also refuses every `any` (`NORN-V2-ANY`), brand cast (`NORN-V2-BRAND-CAST`) and suppression comment (`NORN-V2-SUPPRESS`). No scaffolded command checks empty `catch` blocks or conditional spreads; review them by hand.",
  },
]

const FENCE = "```"
const bullets = (items: ReadonlyArray<string>) => Array.map(items, (item) => `- ${item}`).join("\n")

const renderTrait = (trait: AgentTrait): string =>
  `# ${trait.id}\n\n${trait.summary}\n\n**Rule:** ${trait.rule}\n\n## Do\n\n${bullets(trait.do)}\n\n## Avoid\n\n${bullets(trait.avoid)}\n\n## Verify\n\n${FENCE}bash\n${trait.verify.join("\n")}\n${FENCE}\n${trait.enforcement === undefined ? "" : `\n${trait.enforcement}\n`}`

/** The `.agents/traits/` starter pack `norn-ts init` writes: one Markdown file per trait and an `index.json` manifest. */
export function traitFiles(): Record<string, string> {
  const index = { format: "norn-agent-traits/1", traits: Array.map(AGENT_TRAITS, ({ id, summary }) => ({ id, summary, file: `${id}.md` })) }
  return {
    ".agents/traits/index.json": `${JSON.stringify(index, null, 2)}\n`,
    ...Object.fromEntries(Array.map(AGENT_TRAITS, (trait) => [`.agents/traits/${trait.id}.md`, renderTrait(trait)])),
  }
}
