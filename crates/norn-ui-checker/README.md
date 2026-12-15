# `norn-ui-checker`

Ring-1 UI and Widget UX checker extracted out of Ring-0 `norn-checker`.

## Responsibility

Validates widget artifact payloads (`envelope`, `locale_maps`), Core v2 typed Widget UX
contracts (`widget_ux`), unified declarative `norn-datalog` UI/interaction/layer/catalog/machine
laws (`ui_laws`), compact statechart reachability, outcome coverage, determinism, and backend
lifecycle composition (`ui_machine`), Ring-1 UI-to-backend ontology anchoring (`ui_ontology`),
and the pinned `@ui-sdk/core` catalog (`ui_sdk`).

Delegates semantic graph, Core expression, Datalog evaluation, lifecycle, and soundness
verification to Ring-0 `norn-checker`, `norn-core`, `norn-datalog`, `norn-expr`, and `norn-ir`,
keeping Ring-0 strictly free of UI/widget checking modules.

## Boundary

- Ring: `One`
- Allowed `norn-*` dependencies: `norn-checker`, `norn-core`, `norn-datalog`, `norn-expr`, `norn-ir`
- Zero host/runtime/IO dependencies; `#![forbid(unsafe_code)]`, pure deterministic checking (`wasm32`-clean).
