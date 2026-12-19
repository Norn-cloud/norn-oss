---
name: norn-authoring
description: Use for Norn projects, typed domain packs, policies, laws, source mappings, and apps using the installed Norn runtime. Covers norn.json, source-v2 reuse, project admission, signed readback and the boundary with development of the Rust engine or shared renderer.
---

# Author a Norn app

Start with the user's workflow. Identify the actor, active organization and environment, records they can see, action they can take, expected refusal and durable outcome. Locate the nearest `norn.json`, any pack lock, existing app declarations, and the installed CLI version. Respect the project's pinned CLI and matching SDK.

## Reuse first

1. Search the installed definitions and upstream `norn-packs.json` before defining a new object, duty, action or screen. Prefer one shared implementation of each business rule.
2. Use `norn add <id> --from <trusted-repository> --ref <commit>` for an editable copy. Keep the lock. Preview `norn pack diff <id> --ref <commit>` and `norn pack update <id> --ref <commit>` before applying an update. Preserve local edits and resolve conflicts explicitly.
3. Use typed `@norn/authoring/v2` declarations. Expose actual typed links, independent anchors, units, lifecycle restrictions, authorized actions and evidence. Keep private policy, credentials and imported records outside reusable source. Regenerate IR and clients from the source.
4. Bind the existing signed-in shell to the admitted catalog. Reuse its session, workspace selector, queue, detail, reviewed action and receipt surfaces. Use native `Norn.view` declarations for reads and typed screen builders supplied by the installed shell. Only use `Norn.page` when both the pinned SDK and the renderer support it. Treat raw Exact `.contract` and `.forma` files as shared renderer internals. App installation must not depend on authoring them or running a separate UI setup script. If a necessary binding is missing, isolate the shared renderer work and keep the feature visibly unavailable. Never implement an app as a parallel React site, static HTML screen, custom login or client-side store of business facts.

## Run the workflow

From the app root use the installed CLI, with the project's declared bases or `--foundation` as appropriate.

```sh
norn version --json
norn fmt --check .
norn check --source . --json
norn test --source . <scenario-file-or-directory>
```

On versions supporting project discovery, run `norn check` from the app or its installed source pack. Confirm the parent lock and app scope appear in the assembly. On older releases list installed source directories explicitly in the parent manifest. A single-file check cannot qualify the assembled app. Use negative controls to confirm the installed CLI enforces any new policy you depend on.

Routine app, SDK-consumer, model and screen edits use local or in-browser admission. They need no application CI workflow, Rust build, custom frontend bundle or dedicated build machine. Keep engine, shared renderer and generator changes in their own release path. An unavailable build environment for those changes still permits work on the installed runtime.

For a disposable signed trial with a compatible SDK, use `withSignedCell` from `@norn/authoring/testing` with the installed CLI. See `tools/norn-ts/examples/signed-project.ts`. Synthetic identities stay on loopback.

For an authorized local or hosted trial, plan the exact source change against the intended cell. Apply only within the approved scope and revision. Check the real signed session, allowed read, preflight, commit, receipt, reload and replay. Exercise the wrong role, stale input and a different workspace. Check source and aggregate disclosure together. Never substitute a more powerful identity to demonstrate a user's access.

Report separately what was admitted, sampled through the runtime, or proved. A proof names its assumptions and corresponding implementation. A passing model, compiled UI or screenshot alone cannot establish the end-to-end result. State missing evidence precisely.

In the engine checkout see `docs/authoring/agent-handbook.md`, `crates/norn-authoring/README.md`, `DESIGN.md`, `packs/README.md` and `fixtures/examples/purchase-requests`.
