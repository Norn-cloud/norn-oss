# norn-cli

Native `norn` CLI for compiling (`@norn/authoring/v2` typed Core: `RuleIR v3`, `ActionContract v2`, `EntityIR v2`), checking, explaining, running local/self-hosted cells, and managing packs. See [QUICK_START.md](../../QUICK_START.md), `norn --help`, and the [pinned CLI contract](cli.contract.json).

## Key workflows

- **Author and check:** `norn compile <path>`, `norn check --source <path> [--org <org> --env <env>] [--foundation|--base <pack>]`, `norn fmt`, `norn profile`, `norn question`, and `norn dashboard`.
- **Review proof coverage:** `norn check --artifacts artifacts.json --json` includes `featureReachability`, with finite lifecycle topology, action surface obligations, the checker admission receipt binding, and explicit unknown semantic guarantees.
- **Explain:** `norn explain <action|law|concept> [id]`.
- **Run scenarios:** `norn test --source <path> <scenarios>`, only in a CLI built with `--features scenarios`. The pinned contract records this command too.
- **Packs and cells:** `norn add <pack> --from <repo>`, `norn pack diff|update <pack>`, `norn cell plan|apply|backup|restore|verify-proof`, `norn dev`, `norn serve`, and `norn perform`.
- **Agent surface:** `norn mcp` exposes bounded read-only tools over stdio; `norn capabilities` lists the available operations and schemas.

## Checking a system service layout

Run `norn serve check-services layout.json` before rolling out a set of long-running system services. Add `--running` as root on a Linux host to compare the layout with the services that are running now. Without root the command can't read the running program and stops with an error. It needs systemd 251 or newer; Ubuntu 22.04 has an older one. This check is for separate service identities on one host. The per-user units printed by `init-systemd` share a user and have a different trust model.

A minimal input looks like this. Supply the actual absolute program path and arguments for each unit.

```json
{
  "format": "norn-services/v1",
  "services": [
    {
      "unit": "cell.service", "role": "business", "identity": "cell", "dynamicUser": true,
      "command": ["/usr/bin/norn", "serve", "--org", "one", "--env", "live", "--artifacts", "/etc/cell/model.json", "--bind", "127.0.0.1:4040", "--data-dir", "/var/lib/cell", "--issuer", "https://id.example", "--jwks-url", "http://127.0.0.1:4041/keys"],
      "listen": "127.0.0.1:4040", "keyServer": "127.0.0.1:4041", "stateDirectory": "cell",
      "calls": [], "requires": [], "partOf": [], "restart": "on-failure"
    },
    {
      "unit": "keys.service", "role": "signer", "identity": "keys", "dynamicUser": true,
      "command": ["/usr/bin/public-key-server", "--bind", "127.0.0.1:4041"], "listen": "127.0.0.1:4041",
      "calls": [], "requires": [], "partOf": [], "restart": "on-failure"
    }
  ]
}
```

Include the complete local graph. List outbound loopback addresses in `calls` and service names in `requires`, `wants` and `partOf`. Declare a dedicated local `signer` for explicit JWKS URLs. External discovery is outside this check. A `business`, `gateway`, `ingress` or `signer` must stay independent of any `collector`, including through a `support` service. Keep secrets out of the layout and arguments.

The running comparison samples active services twice. It checks the loaded settings, the arguments, user ids and start time of the main process, and that the running program is the same file as the one at the declared path. It refuses start commands with special privileges, ambient capabilities, extra groups, and mounts or extension images that can replace the program. The service type is `simple`, `exec`, or `notify` with `NotifyAccess=main`; `notify-reload` is refused. A unit may depend on units of the layout, mounts, `system.slice`, `sysinit.target`, `basic.target` and `shutdown.target`; any other target, socket or service is refused. Use private state under `/var/lib` with mode 0700, `NoNewPrivileges=yes`, `PrivateTmp=yes`, `ProtectSystem=strict` and `ProtectHome=yes`. Declare any `workingDirectory` and `privateNetwork` flag. For a fixed environment supply `environmentSha256`, the lowercase SHA-256 of the intended systemd `Environment` property value without the trailing newline. Otherwise the property must be empty. Extra commands, environment files, alternate roots and writable path exceptions are unsupported. The check relies on the declared roles and calls. It does not discover traffic inside executables or guarantee future availability.

## Checking rule cost

For action rules and integrity invariants, `norn check` reports a conservative upper bound when it exceeds the runtime limit of 10,000 units per rule. The JSON and compact formats include `ruleFuelRisks` with the artifact, action if applicable, rule, JSON pointer, bound, budget, potential traps and output range status. These estimates live outside the admission receipt.

An `unproved` estimate leaves capacity for the full input range unknown. A short list or a branch that skips work can still succeed. Use a scenario with representative maximum inputs to reproduce a runtime `core.fuel` refusal. Proof search limits and view evaluation have separate budgets.

## Compare evidence offline

From the repository root, run `norn completeness fixtures/completeness/commerce.json`.
This synthetic probe deliberately lacks coverage. The command prints the
findings for the supplied observations and exits
with status 1. Success requires at least one satisfied assertion and no missing
evidence, proven absences or counterexamples.

Use `norn completeness --clients matrix.json` to compare independently collected
client results. The input has a `probe` and an array of `exercises`. Each exercise
names one `surface` (cli, hosted, web or native), an `expectedAccess` (allowed
or denied) and an `outcome`. For an allowed read, supply a `projection` containing
the complete report or `evidence` containing an array of authorized batches.
The checker replays batches under the probe's assertions and bindings. It compares
the observations, coverage windows and resulting report. Reordered observations
and identical retries are equivalent. Empty evidence leaves the surface unknown.

Include a top-level `policy` when the reviewed binding requires independent actors
or a decision before an effect. Its `bindingRevision` must match the probe.
For example, the [commerce policy](../../fixtures/completeness/commerce.policy.json)
compares the reporter and collector on a settlement. Supply independently
collected observations to evaluate your own deployment.

For a denied read, supply a `deniedRead` with its citation and pins. Denial requires a sampled or
runtime-enforced observation from the client. A policy proof alone leaves that
surface unknown, as does omitting it. Conflicting pins still fail comparison.
Repeating a surface is an error. All four must match and the reference must pass.
The comparator does not authenticate the supplied evidence or contact a client.

## Review a CLI contract change

When the command tree changes, the native test fails and CI publishes the
generated JSON as a candidate. Follow the run summary to download the matching
artifact, check its SHA-256 and inspect the diff. Confirm that existing commands
and flags retain their behavior before accepting additions. Commit the reviewed
snapshot and rerun the test. CI never updates the tracked file.
