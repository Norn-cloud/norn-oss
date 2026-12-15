import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  copyFileSync,
  currentEnv,
  currentProcess,
  ensureDir,
  isRegularFile,
  repoRoot,
  runChecked,
  runInheritChecked,
  runMain,
  which,
  withTempDir,
  writeErrLine,
  writeFileText,
  writeLine,
} from "./lib/runtime.ts"

const USAGE =
  "usage: NORN_VM_CLI=<runner VM CLI> bake-warm-image.ts [--from <base snapshot>] [--name norn-ci-warm] [--type default] [--ttl 7200] [--warm-mbx] [--verification-tools <dir holding bootstrap-verification-tools.sh and check-verification-tools.sh>]"

const PROVISION_SCRIPT = `#!/usr/bin/env bash
set -euo pipefail
warm_mbx=0
warm_mbx_bucket=""
warm_mbx_endpoint=""
warm_aws_key_id=""
warm_aws_secret=""
if [[ \${1:-} == --warm-mbx ]]; then
  warm_mbx=1
  IFS= read -r warm_mbx_bucket || true
  IFS= read -r warm_mbx_endpoint || true
  IFS= read -r warm_aws_key_id || true
  IFS= read -r warm_aws_secret || true
fi
exec < /dev/null

here=$(cd "$(dirname "$0")" && pwd)
bin=$HOME/.local/bin
mkdir -p "$bin"
export PATH="$bin:$HOME/.cargo/bin:$PATH"
source_root=$here/src
if ((warm_mbx)); then
  # Incremental sessions are valid only at the runner's checkout path.
  source_root=$HOME/actions-runner/_work/norn-oss/norn-oss
fi
mkdir -p "$(dirname "$source_root")"
# Never take ownership of an existing checkout, even on a reused base image.
mkdir "$source_root"
work=$(mktemp -d)
trap 'rm -rf -- "$work" "$source_root" "$here/src.tar.gz" "$HOME/.aws"' EXIT

tar -xzf "$here/src.tar.gz" -C "$source_root"
rm -f -- "$here/src.tar.gz"

rustup toolchain install 1.100.0 --profile minimal --component rustfmt,clippy --target wasm32-unknown-unknown --no-self-update
rustup toolchain install nightly-2026-08-18 --profile minimal --no-self-update
rustup default 1.100.0
export RUSTUP_TOOLCHAIN=1.100.0

fetch() {
  local archive=$work/$1 url=$2 digest=$3
  shift 3
  curl -fsSL --retry 3 -o "$archive" "$url"
  printf '%s  %s\\n' "$digest" "$archive" | sha256sum -c --quiet -
  mkdir -p "$archive.d"
  case $archive in
    *.zip) unzip -q "$archive" -d "$archive.d" ;;
    *) tar -xzf "$archive" -C "$archive.d" ;;
  esac
  for member in "$@"; do install -m 755 "$archive.d/$member" "$bin/"; done
}
fetch nextest.tar.gz https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-0.9.152/cargo-nextest-0.9.152-x86_64-unknown-linux-musl.tar.gz \\
  521c5f790ed07ee69d0a88403d9d86a8c8ab27977f12fc73f22aa4e7e14a0f71 cargo-nextest
fetch cargo-deny.tar.gz https://github.com/EmbarkStudios/cargo-deny/releases/download/0.22.2/cargo-deny-0.22.2-x86_64-unknown-linux-musl.tar.gz \\
  9f831cfb5d03a5093c0810091a7bd3b5e4724a1288cbe5718d8ce8cef2590adf cargo-deny-0.22.2-x86_64-unknown-linux-musl/cargo-deny
fetch cargo-mutants.tar.gz https://github.com/sourcefrog/cargo-mutants/releases/download/v27.1.0/cargo-mutants-x86_64-unknown-linux-gnu.tar.gz \\
  dfe6dc37d0342c891d2829b5a695aa57c2d0edecef7e7d0399a30cc6e206411e cargo-mutants
fetch wasm-bindgen.tar.gz https://github.com/wasm-bindgen/wasm-bindgen/releases/download/0.2.129/wasm-bindgen-0.2.129-x86_64-unknown-linux-musl.tar.gz \\
  82d12bb940e2d4e72e0d5605387fc1b8ca179044e012b620f0ce4e7440e8320e wasm-bindgen-0.2.129-x86_64-unknown-linux-musl/wasm-bindgen
fetch uv.tar.gz https://github.com/astral-sh/uv/releases/download/0.13.10/uv-x86_64-unknown-linux-musl.tar.gz \\
  5597970380083a340b7983af05a84824b4db1c62b7059c796935b7fd6dc95fd2 uv-x86_64-unknown-linux-musl/uv uv-x86_64-unknown-linux-musl/uvx
fetch mold.tar.gz https://github.com/rui314/mold/releases/download/v3.0.0/mold-3.0.0-x86_64-linux.tar.gz \\
  6c90d4a474c7c0409dfb575be03a5345878ac14fdba18de8b40fa58c60121189 mold-3.0.0-x86_64-linux/bin/mold
ln -sf mold "$bin/ld.mold"
fetch bun.zip https://github.com/oven-sh/bun/releases/download/bun-v1.4.5/bun-linux-x64.zip \\
  94559b3b528995a49452f9f2404cec74f2efd7d06e0a000a8cd214b02c3666eb bun-linux-x64/bun

for pkg_dir in tools/norn-ts packages/norn-sdk packages/norn-reconcile tools/lint; do
  if [[ -f "$source_root/$pkg_dir/package.json" && -f "$source_root/$pkg_dir/bun.lock" ]]; then
    (cd "$source_root/$pkg_dir" && bun install --frozen-lockfile --ignore-scripts --backend copyfile)
  fi
done

(cd "$source_root" && bun scripts/ci/install-moon.ts "$bin")
(cd "$source_root" && bun scripts/ci/install-mbx.ts "$bin")
(cd "$source_root" && bun scripts/ci/install-public-api.ts "$bin")
(cd "$source_root" && bun scripts/ci/install-python-tools.ts "$bin")

# Only cache downloaded packages. Workers always create fresh environments.
export UV_CACHE_DIR="$HOME/.local/share/norn-ci/uv"
uv venv --quiet --python python3 "$work/uv-warm"
uv pip install --quiet --python "$work/uv-warm/bin/python3" jsonschema==4.25.1 PyYAML==6.0.3 openapi-spec-validator==0.9.0
for requirements in requirements.txt examples/requirements.txt; do
  uv venv --quiet --python python3 "$work/sdk-\${requirements%%/*}"
  uv pip install --quiet --python "$work/sdk-\${requirements%%/*}/bin/python" --require-hashes \\
    -r "$source_root/sdks/python/$requirements"
done

if [[ -f $here/scripts/bootstrap-verification-tools.sh ]]; then
  export NORN_VERIFICATION_TOOL_ROOT=$HOME/norn-verification-tools
  bash "$here/scripts/bootstrap-verification-tools.sh"
  bash "$here/scripts/check-verification-tools.sh"
fi

(cd "$source_root" && cargo fetch --locked)
(cd "$source_root" && cargo fetch --locked --manifest-path crates/norn-skeleton-guard/Cargo.toml)
(cd "$source_root/crates/norn-cell-rivet" && cargo fetch --locked)

if ((warm_mbx)); then
  (
    # The snapshot excludes ~/.cache. Keep the compiler store on saved disk.
    export MBX_CACHE_DIR="$HOME/.local/share/norn-ci/mbx"
    export MBX_TARGET_VIEWS="false"
    export MBX_SHARED_INCREMENTAL=true
    export CARGO_PROFILE_TEST_LTO=off
    export MBX_GC_MAX_SIZE="24GiB"
    export MBX_GC_MIN_FREE_SIZE="4GiB"
    export MBX_DISPLAY="plain"
    export MBX_SUMMARY="short"
    export CARGO_PROFILE_DEV_DEBUG="0"
    export CARGO_PROFILE_TEST_DEBUG="0"
    unset CARGO_INCREMENTAL CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS
    if [[ -n $warm_mbx_bucket && -n $warm_mbx_endpoint && -n $warm_aws_key_id && -n $warm_aws_secret ]]; then
      export MBX_REMOTE_URL="s3://\${warm_mbx_bucket}/mbx-oss"
      export MBX_REMOTE_NAMESPACE="norn-oss-checks"
      export MBX_REMOTE_MODE="read-only"
      export MBX_REMOTE_S3_ENDPOINT="\${warm_mbx_endpoint}"
      export MBX_REMOTE_S3_REGION="auto"
      export MBX_REMOTE_S3_FORCE_PATH_STYLE="true"
      export AWS_ACCESS_KEY_ID="\${warm_aws_key_id}"
      export AWS_SECRET_ACCESS_KEY="\${warm_aws_secret}"
      export AWS_EC2_METADATA_DISABLED="true"
      echo "bake: warming local mbx cache (remote read-only enabled, MBX_GC_MAX_SIZE=$MBX_GC_MAX_SIZE)"
    else
      echo "bake: warming local mbx cache (local-only, no remote credentials, MBX_GC_MAX_SIZE=$MBX_GC_MAX_SIZE)"
    fi
    mbx setup --yes > /dev/null
    mbx_shim_dir="\${XDG_DATA_HOME:-$HOME/.local/share}/mbx/bin"
    export PATH="$mbx_shim_dir:$PATH"
    export CARGO="$mbx_shim_dir/cargo"
    (cd "$source_root" && bun scripts/ci/task-env.ts with-checks-cache lint cargo check --locked --workspace --all-targets)
    (cd "$source_root" && bun scripts/ci/task-env.ts with-checks-cache wasm-target cargo check --locked -p norn-checker-wasm --target wasm32-unknown-unknown)
    # Match the checks producer's feature set and code generation. Metadata
    # from cargo check alone cannot satisfy a native build.
    (cd "$source_root" && cargo build --locked -p norn-cli --bin norn -p norn-cell-do --bin norn-dev-host)
    # Seed the three native parity builds. CI still executes every test.
    (cd "$source_root" && bun scripts/ci/task-env.ts with-checks-cache checker cargo test --locked --profile dev -p norn-checker-wasm --test parity --no-run)
    (cd "$source_root" && bun scripts/ci/task-env.ts with-checks-cache cell cargo test --locked --profile dev -p norn-cell-wasm --no-run)
    (cd "$source_root" && bun scripts/ci/task-env.ts with-checks-cache demo cargo test --locked --profile dev -p norn-cell-do --test suites --no-run)
    if [[ -n \${MBX_REMOTE_URL:-} ]]; then
      export MBX_REMOTE_NAMESPACE="norn-oss-native-2"
    fi
    (cd "$source_root" && cargo build --locked --release --manifest-path crates/norn-skeleton-guard/Cargo.toml --bin norn-gate)
  )
fi

unset warm_mbx_bucket warm_mbx_endpoint warm_aws_key_id warm_aws_secret \\
  NORN_MBX_BUCKET NORN_MBX_ENDPOINT AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN \\
  MBX_REMOTE_URL MBX_REMOTE_NAMESPACE MBX_REMOTE_MODE MBX_REMOTE_S3_ENDPOINT \\
  MBX_REMOTE_S3_REGION MBX_REMOTE_S3_FORCE_PATH_STYLE
rm -rf -- "$source_root/target" "$source_root" "$HOME/.aws"

runner_home=/home/runner
mkdir -p "$HOME/.local/share" "$HOME/.cache"
chmod a+rx "$HOME" "$HOME/.local" "$HOME/.local/share" "$HOME/.cache"
share_cache() {
  local src=$1 dst=$2
  [[ -e $src ]] || return 0
  if [[ -w $src ]]; then
    chmod -R a+rwX "$src"
  fi
  if [[ $HOME != "$runner_home" ]] && [[ -w $runner_home || ( ! -e $runner_home && -w /home ) ]]; then
    mkdir -p "$(dirname "$dst")"
    if [[ -L $dst || ! -e $dst ]]; then
      ln -sfn "$src" "$dst"
    elif [[ -d $dst ]]; then
      rm -rf -- "$dst"
      ln -sfn "$src" "$dst"
    fi
  fi
}
if [[ $HOME != "$runner_home" ]] && [[ -w $runner_home || ( ! -e $runner_home && -w /home ) ]]; then
  mkdir -p "$runner_home/.local/share" "$runner_home/.cache"
fi
share_cache "\${CARGO_HOME:-$HOME/.cargo}" "$runner_home/.cargo"
share_cache "\${RUSTUP_HOME:-$HOME/.rustup}" "$runner_home/.rustup"
share_cache "$HOME/.local/bin" "$runner_home/.local/bin"
share_cache "\${XDG_DATA_HOME:-$HOME/.local/share}/mbx" "$runner_home/.local/share/mbx"
share_cache "$HOME/.local/share/norn-ci/mbx" "$runner_home/.local/share/norn-ci/mbx"
share_cache "$HOME/.bun" "$runner_home/.bun"
share_cache "$UV_CACHE_DIR" "$runner_home/.local/share/norn-ci/uv"
if [[ -d $HOME/norn-verification-tools ]]; then
  share_cache "$HOME/norn-verification-tools" "$runner_home/norn-verification-tools"
fi
if [[ $HOME != "$runner_home" && -w $runner_home ]]; then
  chmod a+rwX "$runner_home" "$runner_home/.local" "$runner_home/.local/share" "$runner_home/.cache"
  echo "bake: aligned caches from $HOME into $runner_home"
else
  echo "bake: shared caches in $HOME with a+rwX (runner_home=$runner_home)"
fi

cargo nextest --version | head -n 1
cargo-deny --version
cargo mutants --version
wasm-bindgen --version
uv --version
ruff --version
ty --version
mold --version
bun --version
moon --version
mbx --version
cargo-public-api --version
rustc +1.100.0 --version
rustc +nightly-2026-08-18 --version
touch "$bin/.norn-ci-warm"
rm -rf -- "$HOME/.cargo/registry/src" "$HOME/.cargo/.package-cache" "$HOME/.cargo/.package-cache-mutate"
`

export function runBakeWarmImage(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const env = currentEnv()
    const cli = env.NORN_VM_CLI || ""
    let from = ""
    let name = "norn-ci-warm"
    let vmType = "default"
    let ttl = "7200"
    let verification = ""
    let warmMbx = false

    for (let i = 0; i < argv.length; i += 1) {
      const arg = argv[i]!
      if (arg === "--from") {
        from = argv[++i] ?? ""
      } else if (arg === "--name") {
        name = argv[++i] ?? ""
      } else if (arg === "--type") {
        vmType = argv[++i] ?? ""
      } else if (arg === "--ttl") {
        ttl = argv[++i] ?? ""
      } else if (arg === "--warm-mbx") {
        warmMbx = true
      } else if (arg === "--verification-tools") {
        verification = argv[++i] ?? ""
      } else {
        return yield* Effect.fail(new ScriptError({ message: USAGE, exitCode: 2 }))
      }
    }
    if (!cli) {
      return yield* Effect.fail(new ScriptError({ message: USAGE, exitCode: 2 }))
    }
    if (!which("jq", env)) {
      return yield* Effect.fail(new ScriptError({ message: "bake: jq is required", exitCode: 1 }))
    }

    const root = yield* repoRoot()
    return yield* withTempDir("norn-bake-", stage =>
      Effect.gen(function* () {
        const bakeDir = join(stage, "bake")
        yield* ensureDir(join(bakeDir, "scripts"))
        if (verification) {
          yield* Effect.sync(() => {
            copyFileSync(
              join(verification, "bootstrap-verification-tools.sh"),
              join(bakeDir, "scripts/bootstrap-verification-tools.sh"),
            )
            copyFileSync(
              join(verification, "check-verification-tools.sh"),
              join(bakeDir, "scripts/check-verification-tools.sh"),
            )
          })
        }

        const archivePath = join(bakeDir, "src.tar.gz")
        if (warmMbx) {
          yield* runInheritChecked(["git", "-C", root, "archive", "--format=tar.gz", "-o", archivePath, "HEAD"])
        } else {
          const archivePaths = [
            "Cargo.toml",
            "Cargo.lock",
            "crates",
            "vendor",
            "third_party",
            "scripts/ci",
            "tools/norn-ts/src",
            "sdks/python/requirements.txt",
            "sdks/python/examples/requirements.txt",
          ]
          for (const pkgDir of ["tools/norn-ts", "packages/norn-sdk", "packages/norn-reconcile", "tools/lint"]) {
            if (isRegularFile(join(root, pkgDir, "package.json")) && isRegularFile(join(root, pkgDir, "bun.lock"))) {
              archivePaths.push(`${pkgDir}/package.json`, `${pkgDir}/bun.lock`)
            }
          }
          yield* runInheritChecked(["git", "-C", root, "archive", "--format=tar.gz", "-o", archivePath, "HEAD", ...archivePaths])
        }

        yield* writeFileText(join(bakeDir, "provision.sh"), PROVISION_SCRIPT)

        const newArgs = ["new", "--type", vmType, "--ttl", ttl, "--no-env", "--fail-fast", "--json"]
        if (from) newArgs.push("--from", from)
        const started = yield* runChecked([cli, ...newArgs], { env })
        let vm = ""
        for (const line of started.stdout.split(/\r?\n/)) {
          const trimmed = line.trim()
          if (!trimmed.startsWith("{")) continue
          const parsed = yield* Effect.result(
            Effect.try({
              try: () => JSON.parse(trimmed) as { event?: string; id?: string },
              catch: () => "skip",
            }),
          )
          if (parsed._tag === "Success" && parsed.success.event === "ready" && typeof parsed.success.id === "string") {
            vm = parsed.success.id
          }
        }
        if (!vm || vm === "null") {
          return yield* Effect.fail(new ScriptError({ message: "bake: no VM became ready", exitCode: 1 }))
        }

        return yield* Effect.ensuring(
          Effect.gen(function* () {
            yield* runInheritChecked([cli, "push", vm, bakeDir, "--to", "/home/user/bake"], { env })
            if (warmMbx) {
              const creds = `${env.NORN_MBX_BUCKET ?? ""}\n${env.NORN_MBX_ENDPOINT ?? ""}\n${env.AWS_ACCESS_KEY_ID ?? ""}\n${env.AWS_SECRET_ACCESS_KEY ?? ""}\n`
              yield* runInheritChecked([cli, "exec", vm, "--timeout", "0", "--", "bash", "/home/user/bake/provision.sh", "--warm-mbx"], {
                env,
                stdin: creds,
              })
            } else {
              yield* runInheritChecked([cli, "exec", vm, "--timeout", "0", "--", "bash", "/home/user/bake/provision.sh"], { env })
            }
            yield* runInheritChecked([cli, "exec", vm, "--timeout", "60", "--", "rm", "-rf", "/home/user/bake"], { env })
            yield* runInheritChecked([cli, "snapshot", vm, name], { env })
            yield* writeLine(`bake: saved ${name} from ${vm}`)
            return 0
          }),
          Effect.catch(
            Effect.asVoid(runChecked([cli, "delete", "--yes", vm], { env })),
            () => writeErrLine(`bake: could not delete ${vm}; delete it by hand`),
          ),
        )
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runBakeWarmImage(currentProcess().argv.slice(2))))
}
