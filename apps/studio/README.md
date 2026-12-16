# Exact Studio

Studio uses Exact contracts for the shell, lists, object explorer and graph.
[Forma](exact/app.forma) defines the theme. [Typed screen definitions](exact/screens.ts)
compose registered components and readings. The preview can change these compositions
without rebuilding. New components, bindings and shell code require a new build.

## Try a screen

Run from this directory with Bun. Use an empty preview directory for the first apply.

```sh
bun install --frozen-lockfile --ignore-scripts
export EXACT_PREVIEW_HOME="$(mktemp -d)"
bun run ui check exact/receivables.screen.ts
bun run ui apply exact/receivables.screen.ts 0
bun run ui inspect
bun run ui source receivables
```

The last argument to apply is the expected revision. A first apply creates revision 1.
The CLI parses a restricted TypeScript expression tree. It rejects arbitrary execution.
The local preview stores revisions in SQLite and uses Loro for document edits.
Keep the preview directory private. It can contain local cell data.

## Run the preview

Install the native Norn CLI on PATH. Set EXACT_CHECKOUT to a checkout of
[Expo Exact](https://github.com/expo/exact/tree/bd65cc14719c60eec5823098dd8f2d532248ff55)
at that revision. Install its dependencies with `bun install --frozen-lockfile`
in that checkout and use its pinned Rust toolchain for the build.

```sh
bun run stage
bun run pack:preview
bun run ui enable-cell
bun run live
```

Stage prints the generated project path. Packing builds the web host and contract reader.
The optional enable-cell step checks local definitions and seeds synthetic orders.
Open [Studio](http://127.0.0.1:8765/studio) or [Operations](http://127.0.0.1:8765/).
Use the same preview directory for the server and CLI. Keep this development service on loopback.

For a web build, run `EXACT_STUDIO_ORIGIN=https://studio.example.org bun run build`
with your own HTTPS origin. The output in `dist/exact` needs a same-origin authenticated
backend. The build excludes the preview's recorded explorer catalog.

## Checks and boundaries

```sh
bun test ./test/exact-objects.test.ts
bun run check
CHROME=/path/to/chromium bun run proof
```

The first command exercises projections, refusal handling and screen rules.
The next two build the web target and exercise Exact contract scenarios and browser flows.
Run them separately with the preview stopped.

[Presentation limits](exact/cardinality.ts) apply when staging the project.
The corresponding ceilings reject oversized settings.

| Setting | Default | Ceiling |
| --- | ---: | ---: |
| NORN_UI_MAX_PILLS | 4 | 6 |
| NORN_UI_MAX_KPI_CARDS | 4 | 6 |
| NORN_UI_PREVIEW_ROWS | 6 | 24 |
| NORN_UI_GRAPH_NODES | 60 | 200 |

These are client checks. The host must authorize every read and action.
The [generic checker](../../crates/norn-checker/src/envelope/mod.rs) rejects widget
artifacts that require separate validation. The [UI checker](../../crates/norn-ui-checker/src/lib.rs)
delegates to that checker. Passing Studio tests does not establish ontology admission
or a formal proof of a screen.
