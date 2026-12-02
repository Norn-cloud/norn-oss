# norn

`norn check --artifacts artifacts.json --context context.json` runs the same
checker ABI used by TypeScript authoring and returns its admission report.
`norn openapi` emits the generated core wire contract. Embed `norn-cell` for
transactional cell execution; the public CLI does not embed a product server.

`norn eval --defs DIR --org ID --env ID --rule ARTIFACT_ID` admits the
definition set, resolves the rule's sub-decision closure from its pinned `rule`
dependencies (`norn_checker::rule_closure`, the closure admission checks), and
evaluates JSON-lines `{slice,event}` inputs through `norn-decisions`, the cell's
evaluator. Each response carries `closureDigest`, the Norn1 identity of exactly
the rule set evaluated, and its candidate effects as data under a bounded
operation budget. An unresolved, skewed, cyclic or over-bound closure is refused.

CLI-EVAL-BATCH-1: every input line gets one JSON response on stdout, including
refused records; evaluation continues after a refusal. Stderr reports
`norn eval: N accepted, M refused`. Exit status is zero only when no records
were refused (including an empty batch), and nonzero on any refusal or IO/setup
failure. A blank line is malformed input, rather than an empty batch.
The `eval-batch.test.ts` integration cases exercise the native binary in CI.

`norn remote` discovers and calls an external Norn MCP endpoint using its live
catalog, without a local action whitelist:

```sh
norn remote --url https://norn.example/mcp --org example --env dev --token-env NORN_TOKEN list
printf '%s' '{"id":"example"}' | norn remote --url https://norn.example/mcp --org example --env dev --token-env NORN_TOKEN call example.submit --idempotency-key example-submit-1
```

Calls read a JSON object from stdin, preserve exact numeric tokens and forward
the explicit operation identity. Server tool refusals, protocol errors and HTTP
failures exit nonzero and retain a valid JSON-RPC response on stdout. Bearer
tokens come from the named environment variable and require HTTPS. Redirects
are disabled. `--dev-actor` supports an external server explicitly configured
for local actor headers; production identity and authorization remain on the
server. This command does not supply a local server or install definitions.

The client reuses clap, ureq/rustls and the maintained sse-stream decoder;
MCP event data stays text so business decimals never round through floats.

`norn test` can exercise Core 07 intake with an `observation` step. Its
`observed` field is the strict kernel `Observed` envelope (`id`, `provenance`,
`input`); `input` carries the `norn.raw_observation/v1` record, including its
exact payload digest. Its `mapping` field selects the installed mapping using
`mapping`, `dataset`, `connectorInstance`, `partition`, and `recordedAt`.
Optional `replayed: true|false` asserts whether capture found retained evidence.
The cell derives the mapped facts and findings; scenarios cannot supply either.

Follow capture with
`{"op":"assert_quarantine","type":"example.Row","id":"row-1","actor":{"userId":"r1","roles":["admin"]},"quarantined":true,"findingCount":1}`
to check the retained source subject. Both assertions are required. The step
runs the findings review read (`GET /v1/objects/{type}/{id}/findings`) as its
`actor`, under the same read policy: a caller without Population, Values and
Sources on the row is refused, as is a missing actor or a foreign scope. It
sees only the quarantine flag and the finding count, never values or lineage.
A subject that no captured observation wrote (for example, a row an action
created) is refused rather than passing with zero findings. Use ordinary
`get_object` and `list_objects` steps to test authoritative quarantine
exclusion.

All steps share the same isolated in-memory scenario cell. Capture and
inspection exist only on that cell type, which only `norn test` builds (the
`norn-api` `scenario-harness` feature); file-backed and `norn dev` cells never
expose them. The intake seam uses the existing host's Core 07 observation path,
admitted mappings and logical clock. Neither operation performs network IO or
accepts Function receipts; the `retain_function_receipt` step below does.

`norn perform ACTION --input JSON --idempotency-key KEY --actor ID --role ROLE
--org ID --env ID [--db FILE] [--source PATH]` runs one governed action against
a local cell through the same admission, checker, kernel and access rules as
`norn dev` and `norn test`. With `--db` the cell is a SQLite file that
`norn dev --db FILE` also serves; refusals print the cell's refusal and exit 1.

`norn test` retains a Function receipt (for example a roster solver's proposal)
through the cell's real `retain_function_receipt` intake with a
`retain_function_receipt` step. The scenario grants the service authorities its
test cell accepts (`functionAuthorities`); a test-mode fixture executor signs
the receipt, the host verifies the signature, and the cell reconciles the
dispatch, inputs, pins, deadline and authority. A `fault` (`tampered`, `forged`,
`inputsDiffer`, `otherDispatch`) or an unlisted authority makes the cell refuse
it with `receipt.intake_refused` and a `receipt.<reason>` diagnostic. An action
step's `receiptInputs` passes the retained digest to an action that accepts the
receipt. `examples/shift-roster` runs the whole path on a synthetic shift roster.
