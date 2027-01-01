# `norn-code` Business Pack

Zero-CI `@norn/authoring/v2` domain pack (`code.*`) for the rules of a code host, kept inside `CellActor`. It models repositories, protected branch rules, pull request lifecycles, reviews, CI status checks, and immutable push audit receipts, defining the Ring-0 governance contract evaluated by a Git push-policy adapter over `CellActor` `/v2/actions`. Loading this pack defines the cell-side policy; branch protection is enforced when a host push-policy adapter invokes these actions before advancing Git refs.

## Local Verification

Check the pack directly against the canonical foundation layer:

```bash
norn check --source packs/norn-code/src/norn-code.ts --foundation
```

Compile canonical JSON IR and a typed TypeScript client:

```bash
norn compile packs/norn-code/src/norn-code.ts --org org_demo --env env_test --foundation --client-out generated/norn-code.ts
```

## Entities & Lifecycles

| Entity | Anchor | Lifecycle (`status`) | Purpose |
| --- | --- | --- | --- |
| `code.Repository` | `source.Synced` | — | Governed Git repository metadata (`id`, `slug`, `default_branch`, `archived`, host-stamped `created_by`). |
| `code.BranchRule` | `source.Synced` | `active` (resting) <-> `locked` | Unique per `(repo_id, ref_name)` branch protection rules (`require_pr`, `require_checks`, `require_independent_review`, `allow_force_push`) with emergency freeze support. |
| `code.PullRequest` | `core.Process` | `draft` <-> `open` -> `approved` -> `merged` (completed), `draft` \| `open` \| `approved` -> `closed` (cancelled) | Code change proposal with host-stamped `author_id`, revision counter (`review_cycle`), aggregate check state (`checks_passed`, `checks_failed`), and independent `approved_by`. |
| `code.Review` | `core.Process` | — | Individual review record bound to a pull request, commit SHA (`head_sha`), verdict, and `review_cycle`. |
| `code.StatusCheck` | `core.Process` | — | Individual CI check result bound to a pull request, exact `head_sha`, and `review_cycle`. |
| `code.PushReceipt` | `core.Process` | — | Immutable push audit ledger entry recording `repo`, `ref_name`, `old_oid`, `new_oid`, host-stamped `actor_id`, optional validated `pull_request_id`, `verdict` (`allowed` \| `refused`), and `reason`. |

### Revision Discipline, Order-Independent Checks & Invariants

- Only the pull request author (`ctx.actor.id === ctx.pr.author_id`) may run `code.mark_pull_request_ready`, `code.convert_pull_request_to_draft`, `code.update_pull_request_head`, or `code.close_own_pull_request`. Maintainers and security admins can close any non-finalized pull request (`draft`, `open`, or `approved`) via `code.close_pull_request`.
- `code.update_pull_request_head` is permitted only while a pull request is in `draft` or `open`: it updates `head_sha`, resets both `checks_passed` and `checks_failed` to `false`, and increments `review_cycle` so stale checks or approvals cannot carry across force-pushes (even if a head moves from `H` to `J` and back to `H`).
- `code.record_check` binds every individual `code.StatusCheck` to both `head_sha` and `review_cycle`. A failing check latches `checks_failed = true` and clears `checks_passed = false`; individual passing checks never overwrite `checks_passed` or clear an earlier failure.
- `code.certify_check_suite` records the aggregate CI suite verdict for `(head_sha, review_cycle)` and refuses `passed: true` whenever `checks_failed` is latched for that revision.
- Once approved, `head_sha` and `target_ref` remain immutable until merge (though an approved PR may still be abandoned via `code.close_own_pull_request` or `code.close_pull_request`).
- `code.PullRequest` enforces the invariant that every `merged` pull request has `checks_passed === true`, `checks_failed === false`, `approved_by !== null`, and `approved_by !== author_id`.
- `code.approved_requires_independent_approver` enforces that every `approved` pull request carries an independent `approved_by`.

## Governance & Typed `separationOfDuties`

Explicit least-privilege role grants (`code.governance`):

- `developer`: `open_pull_request`, `mark_pull_request_ready` (author-only), `convert_pull_request_to_draft` (author-only), `update_pull_request_head` (author-only), `close_own_pull_request` (author-only), `judge_git_push`, `judge_direct_git_push`
- `reviewer`: `submit_review`, `approve_pull_request`
- `ci_bot`: `record_check`, `certify_check_suite`, `judge_git_push`, `judge_direct_git_push`, `record_push_refusal`, `record_pr_push_refusal`
- `maintainer`: `register_repository`, `configure_branch_rule`, `merge_pull_request`, `close_pull_request`, `judge_git_push`, `judge_direct_git_push`, `record_push_refusal`, `record_pr_push_refusal`
- `security_admin`: `emergency_lock_branch`, `unlock_branch`, `close_pull_request`, `record_push_refusal`, `record_pr_push_refusal`

Typed separation-of-duties declarations verified at admission:

1. `independentActor` on `code.approve_pull_request` (`binding: "pr"`, `actorFields: ["author_id"]`): an author cannot approve their own pull request.
2. `independentActor` on `code.merge_pull_request` (`binding: "pr"`, `actorFields: ["author_id"]`): an author cannot merge their own pull request.
3. `priorApproval` on `code.merge_pull_request` (`approvalActions: ["code.approve_pull_request"]`, `cycleField: "review_cycle"`, `immutableTerms: ["head_sha", "target_ref"]`): every path to `merged` passes through independent approval with `head_sha` and `target_ref` pinned against post-approval mutation.
4. `emergencyStop` on `code.emergency_lock_branch` (`resource: code.BranchRule`, `binding: "rule"`, `lifecycle: "status"`): pure authority-reducing branch freeze (`active` -> `locked`) that blocks merges and pushes immediately.
5. `independentActor` on `code.unlock_branch` (`resource: code.BranchRule`, `binding: "rule"`, `actorFields: ["created_by"]`): restoring authority (`locked` -> `active`) requires an actor independent of the rule creator.
6. `emergencyStop` on `code.close_own_pull_request` and `code.close_pull_request` (`resource: code.PullRequest`, `binding: "pr"`, `lifecycle: "status"`): terminal cancellation (`draft` | `open` | `approved` -> `closed`).

## Contract for an external Git host (`code.judge_git_push` / `code.judge_direct_git_push`)

Norn does not host Git repositories. An external Git host that uses this pack has to ask the cell through `/v2/actions` before it stores pushed objects or moves a ref:

- **PR-protected branches (`code.judge_git_push`)**:
  - **Bindings (`ids`)**: `repo` (`code.Repository`), `rule` (`code.BranchRule`, unique per `(repo_id, ref_name)`), `pr` (`code.PullRequest`).
  - **Enforcement**: Refuses archived repositories (`code.repository_archived`), mismatched repository/branch bindings (`code.repository_mismatch`, `code.branch_rule_mismatch`), locked branches (`code.branch_locked`), disallowed force-pushes (`code.force_push_denied`), and any pull request that is not `merged` (`code.pull_request_closed`, `code.pull_request_not_merged`) or does not match `repo`, `target_ref === ref_name`, and `head_sha === new_oid` (`code.pull_request_mismatch`). Also enforces `require_checks` (`checks_passed && !checks_failed`, `code.checks_required`) and independent `approved_by` (`code.independent_review_required`), ensuring every protected-branch push flows through `code.merge_pull_request`'s `maintainer` + `independentActor` + `priorApproval` gates.
  - **Exact reviewed commit**: Because `code.judge_git_push` enforces `ctx.pr.head_sha === ctx.input.new_oid`, PR-backed pushes must fast-forward the target ref to the exact immutable commit authorized by review. If squash, rebase, or merge-commit modes are added later, approval must bind to the specific resulting OID rather than relaxing the equality check.
- **Unprotected branches (`code.judge_direct_git_push`)**:
  - **Bindings (`ids`)**: `repo` (`code.Repository`), `rule` (`code.BranchRule`).
  - **Enforcement**: Refuses archived repositories, mismatched bindings, locked branches, disallowed force-pushes, and any rule enabling `require_pr`, `require_checks`, or `require_independent_review` (`code.pull_request_required`). Records an immutable `code.PushReceipt` with `pull_request_id: null`.
- **Receipt and key** (shared by both judgment actions):
  - The action creates the `code.PushReceipt`. Send its new ID both as `ids.receipt` and as `input.receipt_id`, and send an `idempotencyKey` with the request.
  - A repeated key returns the earlier decision and checks nothing again. Use a new key and a new receipt ID for every new decision.
- **Input (`input`)** (shared by both judgment actions):
  - `receipt_id`, `ref_name`, `old_oid`, `new_oid`, `is_force_push`, `reason`.
  - **Trusted `is_force_push` classification**: The Git adapter must derive `is_force_push` from trusted repository state for each ref update (for example, checking whether `old_oid` is an ancestor of `new_oid` in the repository graph), never from untrusted caller metadata. If the adapter cannot determine the classification, it must refuse the update fail-closed.
- **Refusal audit logging**:
  - Use `code.record_push_refusal` (binds `repo`, records `pull_request_id: null`) for standalone push refusals and `code.record_pr_push_refusal` (binds `repo` and `pr`, verifying `pr.repo.id === repo.id`) for PR-associated push refusals.
- **Outcome mapping**:
  - **Commit**: the cell commits the immutable `code.PushReceipt` (`verdict: "allowed"`) and returns its commit receipt hash. The host may then move the ref, under the conditions below.
  - **Refusal**: the cell returns a structured `norn/refusal@2` refusal. The host refuses the push with its code and reason.
- **What the host has to do itself**:
  - Get every ref in a push allowed before it stores any object. If one is refused, refuse the whole push.
  - Move a ref only if it still equals `old_oid`, and do it right after the receipt arrives.
  - A receipt records a decision at one moment. If someone locks the branch between the receipt and the move, that push still lands. Ask `/preflight` again, with a new key and a new receipt ID, just before the move to keep this gap short. An external host can't close it completely.
