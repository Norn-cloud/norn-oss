<!-- Kept under docs/: `norn check --source registry/packs/cloud` compiles every top-level file and refuses Markdown. -->

# cloud pack: Norn Cloud's control plane (Cell Zero)

Norn Cloud runs its own control plane as a Norn cell, "Cell Zero", governed by
this pack. Customer organizations, their hosted cells and their API keys are
objects; every change is a checked action; the quota and lifecycle rules are
laws the cell enforces on every commit. `apps/norn-cloud-host` is the
stateless reconciler that turns cell requests into Rivet actors.

v0 runs under `norn dev` and `norn test` only. Hosting Cell Zero on Rivet
needs a host profile that maps the `cloud.*` roles and grants their
`norn.read` access; it is not built yet (the Rivet host's token verifier maps
only Studio roles, and its reads use the demo grants), so no hosted principal
holds a `cloud.*` role today.

## Types

- **cloud.Organization**: `org_slug`, `display_name`, `plan`
  (`free | pro | enterprise`), cell quota `max_cells`, and `active_cells`.
  Status `active ⇄ suspended → closed`; `closed` is terminal and immutable.
  `close` is refused while any cell holds a quota slot (see Laws).
- **cloud.CellInstance**: one hosted cell, linked to its `organization`, with
  the data-plane `environment_id`, `region`, `desired_release`,
  `rivet_actor_id`, `last_error` and `provision_idempotency_key` (unique).
  Status `requested → provisioning → active | failed`, `provisioning →
  compensating → failed` (`finish_compensation`), `failed → provisioning`
  (retry), `active | failed → draining → deleted`; `deleted` is terminal.
  At most one live (not `deleted`) cell per `(org_id, environment_id)` router
  scope, and none in Cell Zero's own organization `norn_cloud`.
  `quota_holder` is the `org_id` whose quota the cell holds, derived by the
  kernel at request time (a caller-supplied value is replaced) and released
  (`null`) by `mark_deleted`.
- **cloud.ApiKey**: a key of an `organization`, by public `key_prefix`
  (unique, at least 8 bytes) and `scopes`; status `active → revoked`
  (terminal, immutable). The secret is never stored in the cell.

## Laws

- `active_cells_within_quota`: `0 <= active_cells <= max_cells`.
- `active_cell_has_actor_id`: an `active` cell always has a `rivet_actor_id`.
- `closed_org_has_no_active_cells`: a `closed` organization has
  `active_cells == 0`.

`active_cells` counts cells holding a quota slot (every state but `deleted`),
so an organization cannot close while a cell still runs or drains. It is never
the caller's number: `cloud.org.recount_cells` refuses any count that differs
from the kernel's own count of stored cells (`action.precondition_failed`).
Quota is enforced on the live count, not on `active_cells`: `cloud.cell.request`,
`cloud.org.set_quota` and `cloud.org.close` each count the organization's held
cells (`quota_holder = org_id`) in the same fenced aggregate read, rechecked at
commit. A request at the quota, a quota below the held cells, and a close with
any held cell are refused (`action.precondition_failed`), however stale
`active_cells` is. The same request also counts the live cells of its
`(org_id, environment_id)` scope and refuses a second one.

`cloud.cell.mark_active`, like `begin_provisioning`, is refused unless the
cell's organization is `active`. A cell whose organization was suspended
mid-provision is compensated by the reconciler, claim first:
`cloud.cell.begin_compensation` (`provisioning → compensating`, reconciler
only, refused while the organization is `active`) commits before any actor is
destroyed, so `mark_active` (from `provisioning` only) can no longer win.
Then the actor is destroyed and the cell leaves `compensating` by
`cloud.cell.finish_compensation`, its only exit, with `cloud.org_not_active:
the organization is not active`; `mark_failed` leaves `provisioning` only. A
`failed` cell is deleted by draining it: `request_drain` (operator, admin),
then the reconciler's `mark_deleted` once Rivet lists no actor under its key,
which releases its quota slot. Before destroying an actor it found by the
scope's key, the reconciler records it with `cloud.cell.record_actor`, which
is refused unless the cell is still `draining` or `compensating` with no
actor: the key is per scope, so this keeps a stale pass off a replacement
cell's actor.

## Actions and roles

| Action | Roles |
|---|---|
| `cloud.org.create`, `cloud.org.set_quota`, `cloud.org.suspend`, `cloud.org.resume`, `cloud.org.close` | `cloud.admin` |
| `cloud.org.recount_cells` | `cloud.reconciler` |
| `cloud.cell.request`, `cloud.cell.request_drain` | `cloud.operator`, `cloud.admin` |
| `cloud.cell.begin_provisioning`, `cloud.cell.begin_compensation`, `cloud.cell.finish_compensation`, `cloud.cell.record_actor`, `cloud.cell.mark_active`, `cloud.cell.mark_failed`, `cloud.cell.mark_deleted` | `cloud.reconciler` |
| `cloud.api_key.issue`, `cloud.api_key.revoke` | `cloud.admin` |
| reads (`norn.read`) | `cloud.viewer`, `cloud.operator`, `cloud.reconciler`, `cloud.admin` |

Only the reconciler records what Rivet did: no other role, `cloud.admin`
included, can move a cell through provisioning, activation, failure or
deletion. Every rule requires the org and environment scope; an action with
no matching rule is refused (`authz.denied`).

## Checks

```sh
norn check --source registry/packs/cloud --org norn_cloud --env prod
norn test --source registry/packs/cloud --org norn_cloud --env prod \
  registry/packs/cloud/scenarios/cloud.scenario.json
```

`norn test` needs a CLI built with `--features scenarios`.

The scenario covers the full lifecycle (request, provisioning, activation,
drain, deletion, failure and retry), refusals of every non-reconciler role on
reconciler transitions, invalid transitions (`requested → deleted`, leaving
`deleted`), quota at request time, quota changes and close against held cells
while `active_cells` is stale, one live cell per scope and the reserved Cell
Zero organization, `mark_active` refused for a suspended organization,
compensation refused while the organization is active, `mark_active` refused
and `mark_failed` refused from `compensating`, the `finish_compensation`
that ends it, `record_actor` refused for operators, for a cell with an actor
and for a deleted cell, draining a failed cell to `deleted`, the recount
law, suspended organizations, and API key issue and revoke. Object reads in
`norn test` run as the local cell's standard `member` reader. The `norn.read`
rules above take effect only under a host profile that grants them, which is
not built yet (see the top of this file).

`artifacts/` is generated from the `.ts` sources by
`NORN_PACKS_UPDATE=1 bun test test/registry-packs.test.ts` in `tools/norn-ts`.

## Gaps

- NOT BUILT: a Cell Zero host profile on the Rivet host that maps the
  `cloud.*` roles from verified tokens and grants their `norn.read` access.
  Until it exists, Cell Zero runs under `norn dev` / `norn test` only.

- CURRENT: a second request reusing a `provision_idempotency_key` is refused
  by the unique key, but `norn test`'s local cell answers it as `decision.host`
  (500) rather than a typed identity conflict, so the scenario does not pin it.
- PROPOSED: an operator `retry` of a `failed` cell; today only the reconciler
  can move `failed → provisioning`, and it does not retry terminal refusals.
