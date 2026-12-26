# Editable Norn packs

The [root index](../norn-packs.json) lists typed sources you can copy and change. The [registry](../registry/README.md) also contains foundation contracts and historical engine fixtures. Start with one workflow and reuse a pack before adding another model or renderer.

| Pack | Use | Boundary |
| --- | --- | --- |
| [purchase-requests](../fixtures/examples/purchase-requests) | Create a supplier, submit a request and require an independent decision | The ERPNext snapshot is sample input. There is no live connector. |
| [studio-ui](studio-ui) | Inspect and adapt the Studio shell declarations | The shared renderer supplies the signed-in session and bindings. |
| [lake-intent](lake-intent/src) | Propose and review evidence | Only the typed domain is copied. External inference and media adapters require separate configuration. |
| [norn-code](norn-code) | Model repository policy and review | Installing the pack leaves Git hosting disabled. |

## Copy and review

For the first source pack, start in an empty directory outside any existing Norn project. Choose a local project name, organization and environment. Replace the revision with the full commit you reviewed.

```sh
norn add purchase-requests --init orders --org org_demo --env dev --from Norn-cloud/norn-oss --ref <commit>
norn check
```

The CLI stages the editable copy and its lock, then checks the project with foundation and strict anchoring before publishing `norn.json`. The lock supplies the pack's source roots. The scope is local and grants no access to a cell. On Linux and macOS the first install uses exclusive directory renames. A rejected upstream or failed check leaves the destination empty.

With an existing scoped `norn.json`, omit the initialization flags. Add a pack once and use the update commands for later revisions.

```sh
norn add purchase-requests --from Norn-cloud/norn-oss --ref <commit>
norn check --source . --foundation
norn pack diff purchase-requests --ref <new-commit>
norn pack update purchase-requests --ref <new-commit>
```

With a CLI built with `--features scenarios`, run the pack's scenarios with `norn test --source . --foundation packs/purchase-requests/tests`.

A trusted local Git checkout also works as `--from /path/to/checkout`. Its canonical absolute path becomes the lock source. Keep a portable repository URL when the environment can fetch it directly. Review upstream and local changes before using `--write` or `--continue`.

A fresh `source-v2` lock entry contributes the installed pack's declared source directories. Without a pack manifest the installation directory is the source. Keep editable UI assets, scenarios, adapters and recorded examples alongside the source directory. The containing project selects scope and dependencies. A pack cannot change them through its own manifest. For older CLIs or lock entries without `packKind`, list the relative source directories explicitly in the parent `sources` array. The compiler joins imports across declared source roots and preserves independent module namespaces.

## Refresh an older source lock

Use the full commit already recorded in the lock as `<locked-commit>`. The CLI checks the original upstream index and file hashes. If the index labels this copy `source-v2`, the preview reports the lock update even when there are no file changes.

```sh
norn pack diff purchase-requests --ref <locked-commit>
norn pack update purchase-requests --ref <locked-commit>
```

Review the staged patch. Use `norn pack update purchase-requests --write`, then `norn pack update purchase-requests --continue` and run `norn check`. The final step records the source kind. Local edits remain part of the project. A template or an upstream kind change cannot silently turn into installed source.

## Runtime checks

Use the installed CLI and the [authoring workflow](../docs/authoring/agent-handbook.md). Downstream apps and packs have no CI workflow. A scenario exercises the actions and actors it names. For an actual installation, check the signed-in user's workspace, authorized read, committed result, retry and refusal paths on a durable cell. Keep a failed admission visible and correct the typed source.
