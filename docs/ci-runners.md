# CI runners

Unset pool labels route jobs to GitHub-hosted `ubuntu-24.04`.
`scripts/ci/moon-group.sh` selects `hosted` for GitHub-hosted jobs, `warm`
for self-hosted jobs and baked VMs, and `local` elsewhere. Override with
`NORN_CI_PROFILE`. Tests and cache permissions stay the same.

## Pools

| Pool | Label | Repository variable | Runs | Runners |
|---|---|---|---|---|
| Pull request | `norn-pr` | `NORN_PR_RUNNER` | heavy `test` groups of same-repository pull requests by maintainers | 2, at most 3 |
| Main | `norn-main` | `NORN_MAIN_RUNNER` | heavy `test` groups of merge groups, pushes to `main`, and `nightly` | 1, at most 2 |

Each pool uses one runner size. Native workers reuse the tested main gate
on an exact match and build it locally on a miss. When WASM
target checks coincide with parity or authoring, `checks-lint` restores
only lint archives. The cell worker restores just the cell and demo
archives, falling back to the full main checks cache on a miss. The cell worker separates the demo from the CLI build
and the cell oracle from the checker oracle when either pair would serialize.
If dev-host also needs the cell package, require both conflicts to justify
a possible second build on a cold cache. Broad PRs can schedule six test
workers, subject to available runner capacity.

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
only after maintainer approval ([settings](repo-settings.toml)).

### Runner lifecycle

- Start ephemeral workers from `norn-ci-warm` when queued. Deregister after
  one job, stop after seven idle minutes and recycle daily after image refresh.
- Use a clean checkout and wipe the work directory between jobs. Before
  checkout, use `ACTIONS_RUNNER_HOOK_JOB_STARTED` to remove `target/`,
  `.moon/cache/`, `node_modules/`, `$RUNNER_TEMP` and outputs older than the
  image. Restore Moon outputs from Actions only.
- Restrict the runner group to this repository. Keep only the registration
  token on the VM. Use short-lived credentials for remote cache access.
- Hosted and warm workers serialize non-core groups internally on 1–2 CPUs.
  On 3–4 CPUs, checks and native-2 allow two tasks. Secondary Cargo uses
  half the CPUs when parallel (1–8 jobs). Set `MOON_CONCURRENCY` and
  `NORN_CI_AUX_JOBS` to override.
- Warm workers retain 24 GiB with a 4 GiB GC free-space floor. Bake with
  `--warm-mbx` to seed `~/.local/share/norn-ci/mbx` outside the excluded
  cache directory. In mbx 2.0, `MBX_GC_MAX_SIZE` also caps downloads per
  session. Prefetch stops halfway to reserve restores.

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
| mbx | 2.0.0 | `scripts/ci/install-mbx.sh`, sha256-pinned |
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

Heavy `test` jobs install checksum-pinned `mbx` 2.0.0 and fetch scoped S3/R2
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
  use only a prewarmed local cache if present. Otherwise they skip the shim.

### Moon task cache

Pull requests and merge groups restore the Moon task cache of `main` and run
with `MOON_CACHE=read`; they never write it. A push to `main` runs with
`MOON_CACHE=read-write`, prunes stale outputs (`moon clean --lifetime "1 day"`),
hands its `.moon/cache` to the `cache` job as a one-day artifact, and only that
job saves it to the Actions cache, after the test jobs and even when one fails.
The workflow never cancels a push run, and each group's save is serialized.

## Warm image

`scripts/ci/bake-warm-image.sh` builds `norn-ci-warm` with pinned tools,
Rust targets and components, and Cargo registries for the root, guard and
Rivet workspaces. `--verification-tools <dir>` runs that directory's
`bootstrap-verification-tools.sh` and `check-verification-tools.sh` for
Verus, Lean, Quint and Z3. It provisions one VM from `--from <snapshot>`,
checks versions, saves `--name` and deletes the VM even on failure.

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
