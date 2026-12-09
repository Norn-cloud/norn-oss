# norn-ref

An independent big-step interpreter for Norn v2 JSON IR. The standalone
workspace uses Serde for decoding and SHA-256 for digests. Decimal quantities
use a checked signed 128-bit mantissa and an unsigned 8-bit scale. Division
uses integer long division and rounds once at the requested scale. The
rational oracle reduces fractions and cross-cancels products.

From the repository root, run

```sh
cargo test --locked --manifest-path tools/norn-ref/Cargo.toml
cargo test --locked --manifest-path tools/norn-ref/Cargo.toml --test independence
cargo run --locked --manifest-path tools/norn-ref/Cargo.toml -- diff-fixtures
```

The `independence` test (`tests/independence.rs`) examines direct, renamed,
build, development and target-specific dependencies and scans every locked
package and dependency edge. The root package is the sole permitted package
with the `norn-` prefix.

## CLI

`eval-program`, `eval-view` and `replay-trace` each read one JSON document
from a file argument or standard input. Success writes JSON to standard
output. A trap or an unexpected refusal writes `{"trap":"code"}` to standard
error and exits unsuccessfully.

```sh
cargo run --quiet --manifest-path tools/norn-ref/Cargo.toml -- eval-program <<'JSON'
{
  "program": {
    "params": [],
    "body": {
      "lets": [{
        "id": 0, "ty": {"kind":"int","lo":0,"hi":10},
        "op": {"kind":"const","value":{"kind":"int","value":7}}
      }],
      "result": 0
    }
  }
}
JSON
```

The result is `{"fuelUsed":1,"value":7}`. A request can set `fuel`
(default 1,000,000). Each executed binding, visited match arm and fold
iteration costs one unit. Nested evaluation shares the budget. This is the
reference interpreter's deterministic cost model.

### Programs

`program` accepts a structured `CoreProgram` or a v3 rule payload carrying
one in its `program` member. Supply named parameters in `input`. Use nested
objects in `reads` for alias, link hops and final property. Missing optional
reads yield null. `today` is a calendar date. `settings` is an array of v2
setting declarations. Setting lookup uses half-open UTC date ranges and
rejects overlapping versions. Inject reviewed settings for the snapshot.

Wire decimals are strings on output. Dates use `YYYY-MM-DD`. Instants accept
RFC 3339 or exact nanoseconds. Durations accept signed nanoseconds or ISO time
durations such as `PT1H30M`. Temporal nanoseconds use strings on output. Each
binding and the enclosing rule output enforce their declared refinements.
`declassify` preserves the scalar value. View reads require clearance.

### Views and packs

`pack` accepts the compiler's `definitions` document or an array of artifact
envelopes with `payload.extensions["norn.v2/1.0.0"]`. For a view, pass its
`viewId` in `view`, or supply a `ViewIrV2` object there. Provide `rows`
indexed by object type and row ID. Each row has a `values` object and may
have `links` mapping link names to target IDs.

Supply the caller's `clearance` as a canonical `LabelSet`, for example
`{"level":2,"bits":0,"overflow":["finance"],"localOnly":false}`. Input row
labels default to public. Object and property markings come from the pack.
Marking definitions come from envelope `payload.markings`. Supply the trusted
interning order in `markingOrder` when using bits. Unresolved IDs or bits
trap. A grant covers its descendants at dot boundaries. Level and residency
must also permit disclosure.

Visible source rows enter the filter, grouping and aggregation. A withheld
property used by a filter or column refuses the query, including on empty
input. Joined reads check the linked row's label. The result is a `rows`
array ordered by `orderBy`, then truncated to the requested or default limit.
Limits outside `1..=maxLimit` trap.

### Replay

`replay-trace` takes `pack`, initial `rows`, optional `today` and an ordered
`steps` array. Each step contains a `call`. For example

```json
{"call":{"actionId":"treasury.begin_count","actor":"checker",
         "input":{"ids":{"shift":"shift-1"},"input":{}}}}
```

A linked binding derives its ID from the source snapshot. Supplying a
different ID refuses the action. Pin requires a live claim, consume ends it,
and produce reserves a fresh typed ID. All write rules and maker-checker
comparisons read the pre-call snapshot. Before committing, replay checks the
staged property writes, links, invariants, unique tuples, partitioned
half-open intervals and ledger balances. A refusal discards the entire staged
state. Use `expectRefusal` on a step to assert its code and continue the trace.
The reference models action semantics for an already admitted caller. Host
effects for commands, timers, owned rows and external receipts trap.

Each declared ledger supplies a book, unit, balance property and negative
balance policy. Transfers debit and credit the bound accounts. Each book
and unit must sum to zero at genesis and after every commit. A seeded
positive inventory can carry an explicit signed contra balance, for example
`"offsets":{"treasury.drawer_cash":{"minor_unit":"-100.00"}}`. The contra
balance is fixed for the trace.

Digests use SHA-256 of a domain string, a zero byte and compact sorted-key
JSON. The `state/v1` digest covers rows, claim states and opening offsets.
The `genesis/v1` digest covers the initial state digest. Each `receipt/v1`
digest covers its sequence, predecessor, call, evaluation date and post-state
digest. Replaying with a trusted `head` and/or `receipts` compares them to the
recomputed chain, including length. These are reference protocol digests.

### Differential evidence

`diff-fixtures [directory]` discovers committed `compiled.json` files under
`fixtures/authoring_v2` by default. It checks the rule inventory and runs
both embedded rules and separately emitted core programs against independently
calculated values. The treasury corpus exercises three lifecycle states and
seven signed variance boundaries across thirteen programs. Unrecognized
programs require an expectation. The command reports files, programs,
observation cases and evaluations.

The integration tests also compare seeded precious-metal melts against
reduced rational arithmetic, distinguish aggregate rounding from per-line
rounding, and exercise interval endpoints, affine claims, rollback, labelled
aggregates and receipt bit flips. This is sampled semantic evidence. The
suite can run in a separate process from the production engine.
