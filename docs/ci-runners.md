# CI runners

This is the design for the self-hosted runner pools. They are not provisioned
yet: until the repository variables below are set, every job runs on
GitHub-hosted `ubuntu-24.04`.

The private repository freezes at the cutover; from then on the norn-oss copies
of the skeleton guard and the CI scripts are the originals and change only here.

## Pools

| Pool | Label | Repository variable | Runs | Runners |
|---|---|---|---|---|
| Pull request | `norn-pr` | `NORN_PR_RUNNER` | heavy `test` groups of same-repository pull requests by maintainers | 2, at most 3 |
| Main | `norn-main` | `NORN_MAIN_RUNNER` | heavy `test` groups of merge groups, pushes to `main`, and `nightly` | 1, at most 2 |

The two pools never share a VM, so a pull request head never runs where
`main`'s jobs and their artifacts run. Together they stay within 4 runners.
`plan`, `core`, the `cache` job, the `ci` and `nightly` verdicts, `cla` and the
name gate always run on GitHub-hosted runners, so fast checks never spin up a
dedicated VM and required checks still report when no runner VM can start.

### Who reaches a pool

A job takes a pool label only when its pool variable is set and:

- pull request pool: the pull request's head is in this repository, its author
  is in `NORN_FAST_RUNNER_USERS`, and so are the actor and the triggering actor
  of the run;
- main pool: the event is a merge group or a push to `main`, and the actor and
  the triggering actor are in `NORN_FAST_RUNNER_USERS` (add
  `github-merge-queue[bot]` to the list so that pushes the queue makes use the
  pool); `nightly` uses it for its schedule and for maintainers' manual runs.

Every other event, a fork pull request above all, resolves to `ubuntu-24.04`.
Fork pull requests never reach a self-hosted runner, and their workflows run
only after a maintainer approves them ([repository settings](repo-settings.toml)).

### Runner lifecycle

- **Image**: every runner VM starts from `norn-ci-warm` (below), so no job
  installs a toolchain or builds a tool.
- **Start on demand**: the runner controller starts a stopped VM of the right
  pool when a job is queued for its label, up to the pool's maximum, and
  registers it as an ephemeral runner (`--ephemeral`): it takes one job, then
  deregisters.
- **Idle stop**: a VM with no job for 7 minutes (between 5 and 10) stops, and
  a stopped VM costs no compute.
- **Clean checkout**: `actions/checkout` runs with `clean: true` (the default)
  in every job, and the controller wipes the runner's work directory between
  jobs, so no job sees another job's tree.
- **Stale artifacts**: at job start, before checkout, the runner's job-started
  hook (`ACTIONS_RUNNER_HOOK_JOB_STARTED`) deletes `target/`, `.moon/cache/`,
  `node_modules/` and `$RUNNER_TEMP` left in the work directory, and any
  build output older than the image. Moon task outputs come only from the
  restored Actions cache.
- **Daily recycling**: each VM is deleted and recreated from the current
  `norn-ci-warm` once a day, after the image refresh, so no VM lives longer
  than 24 hours or runs an older image.
- **No secrets on the VM**: the runners hold only their registration token.
  The workflows need no repository secret, and the runner group admits only
  this repository.

## Prebuilt tools

CI installs every tool from a release binary with a pinned version, and the
scripts never build one from source. A missing or mismatched tool fails the
task with the version it needs (`scripts/ci/task-env.sh`).

| Tool | Version | Installed by |
|---|---|---|
| Rust | 1.100.0 (rustfmt, clippy, wasm32-unknown-unknown) and nightly-2026-08-18 | `rustup` |
| cargo-nextest | 0.9.152 | `taiki-e/install-action`, no fallback |
| cargo-deny | 0.22.2 | `taiki-e/install-action`, no fallback |
| wasm-bindgen | 0.2.129 | `taiki-e/install-action`, no fallback |
| uv | 0.13.10 | `taiki-e/install-action`, no fallback |
| mold | 3.0.0 | `taiki-e/install-action`, no fallback |
| cargo-public-api | 0.52.0 | `scripts/ci/install-public-api.sh`, sha256-pinned |
| Moon | 2.6.8 | `scripts/ci/install-moon.sh`, sha256-pinned |
| mbx | 1.32.0 | `scripts/ci/install-mbx.sh`, sha256-pinned |
| ruff, ty | 0.17.6, 1.0.0 | `scripts/ci/install-python-tools.sh`, sha256-pinned |
| libduckdb | 2.0.1 | `scripts/ci/install-libduckdb.sh`, sha256-pinned |
| Bun | 1.4.5 | `oven-sh/setup-bun` |
| actionlint, zizmor | 1.7.12, 1.33.1 | `scripts/ci/workflow-checks.sh`, sha256-pinned |
| gitleaks | 8.30.1 | `scripts/ci/secret-scan.sh`, sha256-pinned |

`taiki-e/install-action` does not ship cargo-public-api, and its
`cargo-binstall` fallback may compile from source, so cargo-public-api comes
from its `cargo-quickinstall` release archive, checked against a pinned sha256.

## Compiler and task caches

### Remote Rust compiler cache (`mbx` + S3/R2 over GitHub OIDC)

Heavy `test` jobs install checksum-pinned `mbx` 1.32.0 and fetch scoped S3/R2
credentials from the configured external secret store (`NORN_OIDC_VAULT_API`)
over GitHub OIDC (`scripts/ci/oidc-secrets.sh`):

- **Writer (`main` push only):** enters the `ci-cache-writer` GitHub environment
  (custom branch policy: `main` only), authenticates with
  `NORN_CACHE_WRITER_{IDENTITY,PROJECT}_ID`, and runs `mbx` with
  `MBX_REMOTE_MODE=read-write` against `s3://<bucket>/mbx-oss` (14-day object
  lifecycle expiry).
- **Reader (same-repo pull requests, merge groups, nightly):** authenticates
  with repository-level `NORN_CACHE_READER_{IDENTITY,PROJECT}_ID` and
  runs `mbx` with `MBX_REMOTE_MODE=read-only`.
- **Fork pull requests or unconfigured runs:** receive no OIDC credentials and
  skip the `mbx` shim cleanly so ephemeral builds never pay cold-store overhead.

### Moon task cache

Pull requests and merge groups restore the Moon task cache of `main` and run
with `MOON_CACHE=read`; they never write it. A push to `main` runs with
`MOON_CACHE=read-write`, prunes stale outputs (`moon clean --lifetime "1 day"`),
hands its `.moon/cache` to the `cache` job as a one-day artifact, and only that
job saves it to the Actions cache, after the test jobs and even when one fails.
The workflow never cancels a push run, and each group's save is serialized.

## Warm image

`scripts/ci/bake-warm-image.sh` bakes the image the self-hosted runners start
from, `norn-ci-warm`: the Rust toolchains with their targets and components,
every tool above at the same version, the cargo registry for the root
workspace, the guard and the Rivet workspace, and, given
`--verification-tools <dir>`, the pinned Verus, Lean, Quint and Z3
bundle from that directory's `bootstrap-verification-tools.sh`, checked by its
`check-verification-tools.sh`. It starts one VM from `--from <snapshot>`,
provisions it, verifies every version, saves the snapshot under `--name` and
deletes the VM, also when a step fails.

`NORN_VM_CLI` names the runner provider's command-line client. The script uses
its `new --from`, `push`, `exec`, `snapshot` and `delete --yes` commands.

### Nightly refresh

The runner host refreshes the image once a day, after the nightly CI run, from
a checkout of `main` (a systemd timer, not a workflow, so no repository secret
or workflow can start VMs):

```ini
[Unit]
Description=Bake the norn-ci-warm runner image

[Service]
Type=oneshot
WorkingDirectory=%h/norn-oss
Environment=NORN_VM_CLI=<provider CLI>
ExecStartPre=/usr/bin/git pull --ff-only origin main
ExecStart=/usr/bin/bash scripts/ci/bake-warm-image.sh --from <base snapshot> --name norn-ci-warm --verification-tools %h/norn-verification-tools
TimeoutStartSec=2h

[Timer]
OnCalendar=*-*-* 04:30:00 UTC
Persistent=true

[Install]
WantedBy=timers.target
```

Each refresh costs one VM start. A failed bake keeps the previous image.
