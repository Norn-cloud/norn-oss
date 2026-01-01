#!/usr/bin/env bash
set -euo pipefail

pin="${1:-crates/norn-skeleton-guard/zen-pin.json}"

# Reads a required, non-empty string array from the pin file into the named
# array variable; any jq failure or an empty list aborts the gate.
read_list() {
  local -n out="$1"
  local raw
  raw="$(jq -er "$2 | if type == \"array\" and length > 0 and all(type == \"string\") then .[] else error(\"$2 must be a non-empty string array\") end" "${pin}")"
  mapfile -t out <<<"${raw}"
  if [[ "${#out[@]}" -eq 0 ]]; then
    echo "::error::${pin}: $2 is empty" >&2
    exit 1
  fi
}

tag="$(jq -er .fork.tag "${pin}")"
commit="$(jq -er .fork.commit "${pin}")"
vendor="$(jq -er '.vendor.path | select(type == "string" and length > 0)' "${pin}")"
read_list consumers .tree_gate.consumers
read_list bans_all .tree_gate.forbidden
read_list bans_wasm32 .tree_gate.forbidden_wasm32

if [[ -n "${ZEN_TREE_FIXTURE:-}" ]]; then
  host="native-fixture"
  root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)"
else
  host="$(rustc -vV | sed -n 's/^host: //p')"
  [[ -n "${host}" ]] || { echo "::error::cannot determine the rustc host triple" >&2; exit 1; }
  # cargo tree prints path packages under cargo's own workspace root.
  root="$(cargo metadata --locked --no-deps --format-version 1 | jq -er .workspace_root)"
fi

pkg_args=()
for consumer in "${consumers[@]}"; do
  pkg_args+=(-p "${consumer}")
done

resolve() {
  if [[ -n "${ZEN_TREE_FIXTURE:-}" ]]; then
    cat "${ZEN_TREE_FIXTURE}"
  else
    cargo tree --locked --no-dedupe -e normal,build --target "$1" \
      --prefix none -f '{p}|{f}' "${pkg_args[@]}"
  fi
}

fail=0
err() {
  printf '::error::%s\n' "$*"
  fail=1
}

for target in "${host}" wasm32-unknown-unknown; do
  echo "== ${target}: ${consumers[*]}"
  raw="$(resolve "${target}")"
  # Defensive: drop a dedupe marker if one ever appears, then collapse
  # repeated rows (identical under --no-dedupe).
  tree="$(sed -E 's/ \(\*\)$//' <<<"${raw}" | sort -u)"

  bans=("${bans_all[@]}")
  if [[ "${target}" == wasm32-* ]]; then
    bans+=("${bans_wasm32[@]}")
  fi
  if [[ "${#bans[@]}" -eq 0 ]]; then
    echo "::error::no forbidden crates configured; refusing a vacuous pass" >&2
    exit 1
  fi
  echo "checking ${#bans[@]} banned crates: ${bans[*]}"
  for crate in "${bans[@]}"; do
    if hits="$(grep -E "^${crate} v" <<<"${tree}")"; then
      err "${target}: forbidden crate \`${crate}\` in the integrated tree: ${hits//$'\n'/; }"
      if [[ -z "${ZEN_TREE_FIXTURE:-}" ]]; then
        cargo tree --locked -e normal,build --target "${target}" "${pkg_args[@]}" \
          -i "${crate}" 2>/dev/null | head -40 || true
      fi
    fi
  done

  zen_lines="$(grep -E '^zen[-_]' <<<"${tree}" || true)"
  if [[ -z "${zen_lines}" ]]; then
    err "${target}: no zen-* package in the integrated tree; the gate would be vacuous"
  fi
  while IFS= read -r line; do
    [[ -z "${line}" ]] && continue
    name="${line%% *}"
    actual="$(tr ',' '\n' <<<"${line##*|}" | sed '/^$/d' | sort | paste -sd, -)"
    if ! expected="$(jq -er --arg n "${name}" '.profile[$n] // error("unprofiled") | sort | join(",")' "${pin}" 2>/dev/null)" \
      || ! dir="$(jq -er --arg n "${name}" '.vendor.crates[$n] // error("unvendored")' "${pin}" 2>/dev/null)"; then
      err "${target}: \`${name}\` is not a package of the Norn zen profile (zen-pin.json)"
      continue
    fi
    ok=1
    if [[ "${actual}" != "${expected}" ]]; then
      err "${target}: \`${name}\` resolved features [${actual}] != Norn profile [${expected}]"
      ok=0
    fi
    if [[ "${line}" != *" (${root}/${vendor}/${dir})|"* ]]; then
      err "${target}: \`${name}\` is not the vendored crate ${root}/${vendor}/${dir}: ${line}"
      ok=0
    fi
    if [[ "${ok}" -eq 1 ]]; then
      echo "ok ${name} [${actual}]"
    fi
  done <<<"${zen_lines}"
done

if [[ "${fail}" -ne 0 ]]; then
  echo "zen dependency-tree gate FAILED (see zen-fork-ledger.md)."
  exit 1
fi
echo "zen dependency-tree gate passed for ${vendor} (imported from ${tag} = ${commit})."
