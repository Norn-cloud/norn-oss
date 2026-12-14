# norn-authoring

Native TypeScript authoring compiler and formatter. See the [Rust API](src/lib.rs), [authoring declarations](../../tools/norn-ts/profile/norn-authoring.d.ts), [v2 API](../../tools/norn-ts/src/v2/index.ts), [authoring handbook](../../docs/authoring/agent-handbook.md) and [compiler parity tests](tests/compiler_parity.rs).

## Norn v2 agent skill (typed Core)

Pinned to `@norn/authoring` 0.1.0-alpha.0, typed Core (`norn-core/1`), RuleIR v3 (`ruleVersion: "3"`) and ActionContract v2 (`actionVersion: "2"`).

Import only from `@norn/authoring/v2`: `Norn` (`domain`, `object`, `action`, `rule`, `law`, `affine`, `access`, `declassify`, `view`, `ledger`, `noOverlap`, `refusal`, `setting`, `lexicon`), `T` (refined Core types), `E` (expressions), `P`, `Agg`, `collaborative`, `marking`. A module holds imports, type declarations and `const` bindings. [`v2::compile_program`](src/compiler/v2/mod.rs) lowers it to canonical envelopes (`CoreProgram`, `RulePayloadV3`, `ActionContractV2`) plus an out-of-band origin map. Check with `norn check --source <path> --org <org> --env <env> [--foundation]` and generate a typed client with `norn compile <path> --org <org> --env <env> --client-out generated/norn.ts`.

- Decimals are strings: `E.dec("0.05")`, `T.decimal({ scale: 2, lo: "0", hi: "100.00" })`. A float literal is `NORN-V2-NUMERIC`.
- `E.div(num, den, { scale, rounding })` and `E.dateAddMonths(date, months, "clamp" | "reject")` state their mode (`NORN-V2-ROUNDING`, `NORN-V2-OVERFLOW-MODE`).
- Read objects through declared `slice` aliases: `E.read("loan", "balance")`.
- `Norn.declassify(value, marking, purpose)` takes a parameter or read, a marking id and a snake_case purpose.
- Never cast onto `ObjectId`, `Currency`, `ClaimHandle`, `Proof`, `*Proof` or `*Witness`, never write `any`, never add `@ts-ignore`, `@ts-expect-error` or `eslint-disable` to an authoring module: the compiler refuses them (`NORN-V2-BRAND-CAST`, `NORN-V2-ANY`, `NORN-V2-SUPPRESS`) with no escape hatch.
- Never edit files under `generated/`. The Oxlint preset [`norn-v2-preset.js`](../../tools/lint/norn-v2-preset.js) enforces both rules in app repos.

Brands and proofs guard authors and agents; Cedar and the Ring 0 kernel stay the runtime authority, and the server cell's receipt is final.

Accepted ([`accepted.ts`](../../tools/norn-ts/templates/agent-v2/accepted.ts), type-checked with the package):

```ts
import { type Decimal, E, Norn, T } from "@norn/authoring/v2"

export const lateFee = Norn.rule({
  id: "lending.late_fee",
  params: { balance: T.decimal({ scale: 2, lo: "0", hi: "1000000.00" }) },
  output: T.decimal({ scale: 2, lo: "0", hi: "100000.00", rounding: "half_even" }),
  slice: { loan: { objectType: "lending.Loan", key: "trigger" } },
  body: E.div(E.mul(E.param<Decimal>("balance"), E.dec("0.05")), 12, { scale: 2, rounding: "half_even" }),
})
```

Rejected ([`rejected.ts`](../../tools/norn-ts/templates/agent-v2/rejected.ts)): `useNornAction(action)` returns `{ canRun, refusal, maskedFields, revealPrompt, optimisticPreview, submit }`; `submit` exists only while `canRun` holds, demands that action's run proof and takes branded ids:

```ts
if (!closeLot.canRun) return
// @ts-expect-error a plain string is not an ObjectId<"inventory.Lot">; ids come from reads and SDK calls
await closeLot.submit({ lot: "L1" }, closeLot.proof)
```
