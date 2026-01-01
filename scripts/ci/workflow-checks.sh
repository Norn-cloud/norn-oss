#!/usr/bin/env bash
set -euo pipefail
[[ $(uname -sm) == 'Linux x86_64' ]] || { printf 'workflow lint: no pinned binaries for %s\n' "$(uname -sm)" >&2; exit 1; }
dir=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/workflow-lint.XXXXXX")
trap 'rm -rf -- "$dir"' EXIT
fetch() {
  curl -fsSL --retry 3 -o "$dir/$1.tar.gz" "$2"
  printf '%s  %s\n' "$3" "$dir/$1.tar.gz" | sha256sum -c --quiet -
  tar -xzf "$dir/$1.tar.gz" -C "$dir" "$1"
}
fetch actionlint https://github.com/rhysd/actionlint/releases/download/v1.7.12/actionlint_1.7.12_linux_amd64.tar.gz \
  8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8
fetch zizmor https://github.com/zizmorcore/zizmor/releases/download/v1.32.0/zizmor-x86_64-unknown-linux-gnu.tar.gz \
  bb110cc765eca9cd7efb2e284a956be5974c60027b0970f16397d86208a9957b
"$dir/actionlint" -no-color -shellcheck= -pyflakes= .github/workflows/*.yml
"$dir/zizmor" --quiet --quiet --offline --collect=all --strict-collection --no-config --no-ignores \
  --pedantic --no-progress --format plain .github/workflows
