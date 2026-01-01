# Norn project

Edit src/; never write IR.
Use exact decimals with Norn.decimal; never Schema.Number for money.
Declare object references in `links` (with matching `slice` + `createLinks` on actions).
Use CURRENT authoring syntax (`Norn.type`, `Norn.action`, `Norn.law`, `Norn.decision`, `Norn.flow`); never `TARGET`/`v2` syntax (`concept`, `.where`, `@norn/dsl`).
Keep callbacks inside `norn-zen/7` (no local helpers, loops, `%`, `Date.now()`, or `Math.random()`).

## Loop

The TypeScript project CLI is `norn-ts` (installed via `@norn/cli`); run it as `bunx norn-ts` in this project.
Run `bunx norn-ts fmt` to format sources; add `--check` to check without writing.
Run `bunx norn-ts check src --org <orgId> --env <environmentId>` to compile and admit; the scope is in `norn.json`.
Run `bunx norn-ts dev` to serve the project's cell on loopback; every save is checked and installed or refused.
Run `bunx norn-ts explain action|law|concept <id>` to see what a declaration reads, writes and must preserve.
Add `--json` to `dev` or `explain` for machine-readable output; `check` always prints JSON.
Run `bunx norn-ts --version` to see the CLI version and the commit it was built from.
Run `bunx norn-ts plan/apply --url <url>` for hosted cells and `bunx norn-ts codegen --ts` for SDK types.

## Agents

Call actions over HTTP at the url in `.norn/dev.json` with the bearer token in `.norn/dev.token`.
The `.norn/dev.json` format and the `dev --json` events are experimental.
Use the same checked actions as a human; stamp creator fields with `protected` + `fromCaller` + `writeMode: { kind: "create_only" }`.
Do not edit `.norn/` or generated IR.
A refused edit leaves the last good revision serving; fix the reported source location and check again.
Never bypass admission or weaken a law; unknown evidence is not proof.
Keep changes inside `src/` when authoring the application.

## Native Rust `norn` & zero CI

Norn apps compile, format, check, and test locally or in-browser via native Rust `norn` (`$XDG_CACHE_HOME/norn/runtime/bin/norn`: `check --source`, `compile`, `fmt [--check]`, `test`, `dev`, `mcp`) with zero CI.
Do not add `.github/workflows/` CI pipelines to a Norn app; `norn check --source` refuses them.
