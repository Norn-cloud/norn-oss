# Repository settings

The files in this repository cannot enforce these settings. A repository
administrator applies them in GitHub, and re-checks them after any change to
`.github/workflows/`.

## Branch ruleset on `main`

Create one ruleset, **Protect main**, targeting the default branch, with no
bypass actors.

- **Restrict deletions**: on.
- **Block force pushes**: on.
- **Require linear history**: on.
- **Require a pull request before merging**:
  - required approvals: 1;
  - dismiss stale approvals when new commits are pushed: on;
  - require review from Code Owners (`.github/CODEOWNERS`): on;
  - require approval of the most recent reviewable push: on;
  - require conversation resolution before merging: on.
- **Require status checks to pass**, with "require branches to be up to date"
  off (the merge queue tests the merged result instead). Required checks, by
  their exact names, each from GitHub Actions:
  - `ci` (the verdict job of `.github/workflows/ci.yml`);
  - `cla` (`.github/workflows/cla.yml`).

  Both run on `pull_request` and `merge_group`. The `Name gate` workflow is not
  required: it runs on pull requests only, so a merge group would wait for it
  forever. The `ci` workflow scans the whole tree with the same gate.
- **Require merge queue**:
  - merge method: squash;
  - build concurrency: 5;
  - minimum group size: 1, maximum group size: 5;
  - wait time to meet the minimum group size: 5 minutes;
  - status check timeout: 180 minutes;
  - grouping strategy: only merge non-failing pull requests (all green).

## Actions

Settings → Actions → General:

- **Actions permissions**: allow actions and reusable workflows from
  `Norn-cloud` and actions created by GitHub, plus these exact actions, each
  already pinned to a full commit SHA in the workflows:
  `oven-sh/setup-bun@*`, `taiki-e/install-action@*`.
  Require actions to be pinned to a full-length commit SHA: on.
- **Fork pull request workflows from outside collaborators**: require approval
  for all outside collaborators.
- **Fork pull request workflows in private repositories**: not applicable (the
  repository is public).
- **Send secrets and variables to workflows from fork pull requests**: off.
  Fork pull requests receive a read-only `GITHUB_TOKEN` and no secrets.
- **Workflow permissions**: read repository contents and packages permissions
  (the default `GITHUB_TOKEN` is read-only). Every workflow sets
  `permissions: {}` at the top and grants each job only what it needs.
- **Allow GitHub Actions to create and approve pull requests**: off.

## Self-hosted runners

Self-hosted runners are registered only in an organization runner group,
**norn-oss**:

- repository access: selected repositories, this repository only;
- workflow access: all workflows of that repository (a pull request runs its
  own copy of the workflow file, so a ref-pinned workflow list would refuse
  pull requests);
- allow public repositories: on (required for this repository), so the
  `runs-on` expressions below, not the group, keep forks out.

Fork pull requests never reach a self-hosted runner. A `runs-on` in
`.github/workflows/` resolves to the pull request pool (`vars.NORN_PR_RUNNER`)
only for a pull request whose head is in this repository, opened and run by
accounts in `vars.NORN_FAST_RUNNER_USERS`, and to the main pool
(`vars.NORN_MAIN_RUNNER`) only for a merge group, a push to `main` or the
nightly run, by such accounts or the schedule. Any other event runs on
`ubuntu-24.04`. `docs/ci-runners.md` describes the pools.

## Variables

Settings → Secrets and variables → Actions → Variables:

- `NORN_PR_RUNNER`: the pull request pool's runner label, `norn-pr`; unset runs
  pull requests on GitHub-hosted runners.
- `NORN_MAIN_RUNNER`: the main pool's runner label, `norn-main`; unset runs
  merge groups, `main` and the nightly run on GitHub-hosted runners.
- `NORN_FAST_RUNNER_USERS`: a JSON list of the logins that may use the pools,
  for example `["octocat", "github-merge-queue[bot]"]`.
- `NORN_CLA_ALLOWLIST`: a JSON list of logins exempt from the CLA (the
  copyright holder and bots), for example `["dependabot[bot]"]`.

The repository needs no Actions secrets.

## Branches

- CLA assent is recorded from the signing line in the pull request description;
  maintainers must never add, edit or remove that line in someone else's pull
  request.
- `cla-signatures`: holds `signatures/cla-v1.json`, created once as
  `{"signedContributors": []}`. The `main` ruleset does not cover it; only the
  `cla` workflow writes it, on pushes to `main`.
