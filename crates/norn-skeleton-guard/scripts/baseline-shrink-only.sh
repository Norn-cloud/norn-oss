#!/usr/bin/env bash
# Fails if crates/norn-skeleton-guard/baseline.json gained any entry or raised
# any `ratchets` count relative to a base git ref (default: origin/main), or if
# crates/norn-skeleton-guard/loc-baseline.json gained any file, raised any
# ceiling, or raised `max_non_test_loc`, or if
# crates/norn-skeleton-guard/test-loc-baseline.json raised any per-package
# test LOC ceiling or gained an entry for a package that already exists on the
# base ref. Ceilings are keyed by package identity (Cargo package name,
# package.json name), so a moved package keeps its ceiling; a key that looks
# like a path (`crates/x`, `apps/x`, ...) is a directory without a manifest
# name and exists when that path does. A genuinely new entry must equal the
# package's measured test LOC, which the guard suite checks against the base.
#
# All guard baselines are shrink-only. A file or ratchet rule absent on the
# base ref is treated as a first introduction and is not compared (its schema is
# still validated when present on disk).
# Markdown also freezes paths and ceilings. Its first baseline may list only
# Markdown already present on the base, and strict entries may only shrink.
# Shelfware entries can only be removed after the first baseline.
# Quality freezes each crate's count per category after the first baseline.
# Pass the built norn-guard to run the workspace guards against the same base.
# Usage: baseline-shrink-only.sh [base-ref] [norn-guard]
set -euo pipefail

base="${1:-${NORN_CI_BASE:-origin/main}}"
baseline_file="crates/norn-skeleton-guard/baseline.json"
loc_file="crates/norn-skeleton-guard/loc-baseline.json"
test_loc_file="crates/norn-skeleton-guard/test-loc-baseline.json"
md_file="crates/norn-skeleton-guard/md-doc-baseline.json"
quality_file="crates/norn-skeleton-guard/quality-baseline.json"
repo_root="$(git rev-parse --show-toplevel)"
cd "${repo_root}"

validate_baseline_schema() {
  local old_json="$1"
  if ! jq -ne --argjson old "${old_json}" --slurpfile new "${baseline_file}" '
    ($new | length == 1)
    and ($new[0] | type == "object")
    and ([ "norn_edges", "third_party", "norn_ir_validators" ]
         | all(.[]; ($new[0][.] | type == "array")))
    and (if ($old != null and $old.ring0_ui_modules != null) or ($new[0].ring0_ui_modules != null) then
           ($new[0].ring0_ui_modules | type == "array")
           and ($new[0].ring0_ui_modules | all(.[]; type == "string"))
         else true end)
    and (if ($old != null and $old.ratchets != null) or ($new[0].ratchets != null) then
           ($new[0].ratchets | type == "object")
           and ($new[0].ratchets | to_entries | all(.[];
                 (.value | type == "object")
                 and (.value | to_entries | all(.[]; (.value | type == "number")))))
           and (if $old != null and $old.ratchets != null then
                  ($old.ratchets | keys | all(.[]; ($new[0].ratchets[.] | type == "object")))
                else true end)
         else true end)
  ' >/dev/null 2>&1; then
    printf '::error::%s is empty, malformed, or violates expected baseline schema.\n' "${baseline_file}"
    exit 1
  fi
}

validate_loc_schema() {
  if ! jq -ne --slurpfile new "${loc_file}" '
    ($new | length == 1)
    and ($new[0] | type == "object")
    and ($new[0].max_non_test_loc | type == "number")
    and ($new[0].files | type == "object")
    and ($new[0].files | to_entries | all(.[]; (.value | type == "number")))
  ' >/dev/null 2>&1; then
    printf '::error::%s is empty, malformed, or violates expected LOC baseline schema.\n' "${loc_file}"
    exit 1
  fi
}

validate_test_loc_schema() {
  if ! jq -ne --slurpfile new "${test_loc_file}" '
    ($new | length == 1)
    and ($new[0] | type == "object")
    and ([ "rust", "ts" ] | all(.[]; ($new[0][.] | type == "object")
         and ($new[0][.] | to_entries | all(.[];
               (.value | type == "number") and (.value == (.value | floor)) and (.value > 0)))))
  ' >/dev/null 2>&1; then
    printf '::error::%s is empty, malformed, or violates expected test LOC baseline schema.\n' "${test_loc_file}"
    exit 1
  fi
}

if ! git rev-parse --verify "${base}^{commit}" >/dev/null 2>&1; then
  printf '::error::base ref %s does not resolve to a commit.\n' "${base}"
  exit 1
fi

check_source_baseline() {
  local file="$1" kind="$2" entry old grew
  entry="$(git ls-tree --full-tree --name-only "${base}^{commit}" -- "${file}")"
  if [[ -z "${entry}" && ! -e "${file}" ]]; then
    return 0
  fi
  if ! jq -ne --arg kind "${kind}" --slurpfile new "${file}" '
    ($new | length == 1) and ($new[0] |
      if $kind == "set" then type == "array" and all(.[]; type == "string") and . == unique
      else type == "object" and all(.[]; type == "number" and . == floor and . > 0) end)
  ' >/dev/null 2>&1; then
    printf '::error::%s is missing or malformed.\n' "${file}"
    exit 1
  fi
  if [[ -z "${entry}" ]]; then
    return 0
  fi
  old="$(git show "${base}:${file}")"
  grew="$(jq -r --arg kind "${kind}" --argjson old "${old}" '
    if $kind == "set" then (. - $old)[]
    else to_entries[] | ($old[.key] // 0) as $was
      | select(.value > $was) | "\(.key): count rose from \($was) to \(.value)"
    end
  ' "${file}")"
  if [[ -n "${grew}" ]]; then
    printf '::error::%s grew relative to %s (baseline is shrink-only):\n%s\n' "${file}" "${base}" "${grew}"
    exit 1
  fi
  echo "${file}: no entries added and no count raised relative to ${base}."
}

guard_dir="crates/norn-skeleton-guard"
check_source_baseline "${guard_dir}/shelfware-baseline.json" set
check_source_baseline "${guard_dir}/dead-variant-baseline.json" set
check_source_baseline "${guard_dir}/perf-antipattern-baseline.json" counts
check_source_baseline "${guard_dir}/no-float-money-baseline.json" counts

quality_entry="$(git ls-tree --full-tree --name-only "${base}^{commit}" -- "${quality_file}")"
if [[ -n "${quality_entry}" || -e "${quality_file}" ]]; then
  if ! jq -ne --slurpfile new "${quality_file}" '
    ($new | length == 1) and ($new[0] | type == "object" and all(.[];
      type == "object" and length > 0 and all(to_entries[];
        (.key == "excessive-bools" or .key == "fn-bool-params" or .key == "option-soup" or .key == "wildcard-match")
        and (.value | type == "number" and . == floor and . > 0))))
  ' >/dev/null 2>&1; then
    printf '::error::%s is missing or malformed.\n' "${quality_file}"
    exit 1
  fi
  if [[ -n "${quality_entry}" ]]; then
    quality_old="$(git show "${base}:${quality_file}")"
    quality_grew="$(jq -r --argjson old "${quality_old}" '
      to_entries[] | .key as $crate | .value | to_entries[]
      | ($old[$crate][.key] // 0) as $was
      | select(.value > $was)
      | "\($crate).\(.key): ceiling rose from \($was) to \(.value)"
    ' "${quality_file}")"
    if [[ -n "${quality_grew}" ]]; then
      printf '::error::%s grew relative to %s (quality ceilings are shrink-only):\n%s\n' "${quality_file}" "${base}" "${quality_grew}"
      exit 1
    fi
    echo "${quality_file}: no entries added and no ceiling raised relative to ${base}."
  fi
fi

md_entry="$(git ls-tree --full-tree --name-only "${base}^{commit}" -- "${md_file}")"
if [[ -n "${md_entry}" || -e "${md_file}" ]]; then
  if ! jq -ne --slurpfile new "${md_file}" '
    ($new | length == 1)
    and ($new[0] | type == "object" and keys == ["editable", "shrink_only"])
    and ($new[0] | all(.[]; type == "object" and all(.[];
      type == "number" and . == floor and . >= 0)))
  ' >/dev/null 2>&1; then
    printf '::error::%s is missing or malformed.\n' "${md_file}"
    exit 1
  fi
  if [[ -n "${md_entry}" ]]; then
    md_old="$(git show "${base}:${md_file}")"
  else
    md_old="$(git ls-tree -rlz --full-tree "${base}^{commit}" | jq -Rs '
      [split("\u0000")[] | select(test("\\.md$"; "i"))
       | capture("^[0-9]+ blob [0-9a-f]+ +(?<size>[0-9]+)\t(?<key>[\\s\\S]+)$")
       | {key, value: (.size | tonumber)}] | from_entries
      | {editable: ., shrink_only: .}
    ')"
  fi
  md_grew="$(jq -rn --argjson old "${md_old}" --arg prior "${md_entry}" --slurpfile new "${md_file}" '
    ["editable", "shrink_only"][] as $section
    | $old[$section] as $was
    | $new[0][$section] | to_entries[]
    | if $was[.key] == null then
        "new\t\($section)\t\(.key)\t\(.value)"
      elif .value > $was[.key] and ($prior != "" or $section == "shrink_only") then
        "rose\t\($section)\t\(.key)\t\($was[.key]) to \(.value) bytes"
      else empty end
  ')"
  md_errors=()
  while IFS=$'\t' read -r kind section key detail; do
    [[ -n "${kind}" ]] || continue
    if [[ "${kind}" == rose ]]; then
      md_errors+=("${section}: ${key} ceiling rose from ${detail}")
      continue
    fi
    if [[ "${key}" =~ ^crates/([^/]+)/README\.md$ ]]; then
      crate_manifest="crates/${BASH_REMATCH[1]}/Cargo.toml"
      base_manifest="$(git ls-tree --full-tree --name-only "${base}^{commit}" -- "${crate_manifest}")"
      if [[ -z "${base_manifest}" && -f "${crate_manifest}" ]]; then
        if (( detail <= 2048 )); then
          continue
        fi
        md_errors+=("${section}: new crate README ${key} ceiling (${detail} bytes) exceeds 2048-byte limit")
        continue
      fi
    fi
    md_errors+=("${section}: new entry ${key} is forbidden")
  done <<<"${md_grew}"
  if ((${#md_errors[@]} > 0)); then
    printf '::error::%s grew relative to %s:\n' "${md_file}" "${base}"
    printf '%s\n' "${md_errors[@]}"
    exit 1
  fi
  echo "${md_file}: no disallowed entries added and no ceiling raised relative to ${base}."
fi

baseline_entry="$(git ls-tree --full-tree --name-only "${base}^{commit}" -- "${baseline_file}")"
if [[ -z "${baseline_entry}" ]]; then
  if [[ -f "${baseline_file}" ]]; then
    validate_baseline_schema "null"
  fi
  echo "${baseline_file} does not exist on ${base}; nothing to compare (first introduction)."
else
  base_json="$(git show "${base}:${baseline_file}")"
  validate_baseline_schema "${base_json}"
  added="$(jq -n --argjson old "${base_json}" --slurpfile new "${baseline_file}" '
    ([ "norn_edges", "third_party", "norn_ir_validators" ][] as $k
      | (($new[0][$k] // []) - ($old[$k] // []))[]
      | "\($k): \(. | tostring)"),
    (if $old.ring0_ui_modules != null then
      (($new[0].ring0_ui_modules // []) - ($old.ring0_ui_modules // []))[]
      | "ring0_ui_modules: \(. | tostring)"
    else empty end),
    (($old.ratchets // {}) as $was
      | ($new[0].ratchets // {}) | to_entries[]
      | select($was[.key] != null) | .key as $rule
      | .value | to_entries[]
      | select(.value > ($was[$rule][.key] // 0))
      | "ratchets.\($rule): \(.key) rose from \($was[$rule][.key] // 0) to \(.value)")')"
  if [[ -n "${added}" ]]; then
    printf '::error::%s gained entries relative to %s (baseline is shrink-only):\n%s\n' "${baseline_file}" "${base}" "${added}"
    exit 1
  fi
  echo "${baseline_file}: no entries added and no ratchet raised relative to ${base}."
fi

loc_entry="$(git ls-tree --full-tree --name-only "${base}^{commit}" -- "${loc_file}")"
if [[ -z "${loc_entry}" ]]; then
  if [[ -f "${loc_file}" ]]; then
    validate_loc_schema
  fi
  echo "${loc_file} does not exist on ${base}; nothing to compare (first introduction)."
else
  loc_base_json="$(git show "${base}:${loc_file}")"
  validate_loc_schema
  loc_added="$(jq -n --argjson old "${loc_base_json}" --slurpfile new "${loc_file}" '
    (if $new[0].max_non_test_loc > $old.max_non_test_loc then
      "max_non_test_loc rose from \($old.max_non_test_loc) to \($new[0].max_non_test_loc)"
    else empty end),
    ($old.files as $was
      | $new[0].files | to_entries[]
      | if $was[.key] == null then
          "files.\(.key): new entry (\(.value)) is forbidden"
        elif .value > $was[.key] then
          "files.\(.key): ceiling rose from \($was[.key]) to \(.value)"
        else empty end)')"
  if [[ -n "${loc_added}" ]]; then
    printf '::error::%s grew relative to %s (LOC baseline is shrink-only):\n%s\n' "${loc_file}" "${base}" "${loc_added}"
    exit 1
  fi
  echo "${loc_file}: no entries added and no ceiling raised relative to ${base}."
fi

test_loc_entry="$(git ls-tree --full-tree --name-only "${base}^{commit}" -- "${test_loc_file}")"
if [[ -z "${test_loc_entry}" ]]; then
  if [[ -f "${test_loc_file}" ]]; then
    validate_test_loc_schema
  fi
  echo "${test_loc_file} does not exist on ${base}; nothing to compare (first introduction)."
else
  test_loc_base_json="$(git show "${base}:${test_loc_file}")"
  validate_test_loc_schema
  test_loc_grew="$(jq -rn --argjson old "${test_loc_base_json}" --slurpfile new "${test_loc_file}" '
    [ "rust", "ts" ][] as $lang
    | ($old[$lang] // {}) as $was
    | $new[0][$lang] | to_entries[]
    | if $was[.key] == null then
        "new\t\($lang)\t\(.key)\t\(.value)"
      elif .value > $was[.key] then
        "rose\t\($lang)\t\(.key)\t\($was[.key]) to \(.value)"
      else empty end')"
  # Package identities present on the base: Cargo `[package] name`s of
  # crates/*/Cargo.toml and package.json `name`s under apps/, packages/, tools/.
  base_rust_names=""
  base_ts_names=""
  while IFS= read -r manifest; do
    [[ -n "${manifest}" ]] || continue
    case "${manifest}" in
      crates/*/Cargo.toml)
        base_rust_names+="$(git show "${base}:${manifest}" | awk '
          /^[[:space:]]*\[/ { section = $0; gsub(/[[:space:]]/, "", section) }
          section == "[package]" && /^[[:space:]]*name[[:space:]]*=/ {
            if (!found) { sub(/^[^=]*=[[:space:]]*"/, ""); sub(/".*/, ""); print; found = 1 }
          }')"$'\n'
        ;;
      apps/*/package.json | packages/*/package.json | tools/*/package.json)
        base_ts_names+="$(git show "${base}:${manifest}" | jq -r '.name // empty' 2>/dev/null || true)"$'\n'
        ;;
      *) ;;
    esac
  done < <(git ls-tree -r --full-tree --name-only "${base}^{commit}" -- crates apps packages tools \
    | grep -E '^(crates/[^/]+/Cargo\.toml|(apps|packages|tools)/[^/]+/package\.json)$')
  test_loc_errors=()
  while IFS=$'\t' read -r kind lang unit detail; do
    [[ -n "${kind}" ]] || continue
    if [[ "${kind}" == rose ]]; then
      test_loc_errors+=("${lang}.${unit}: ceiling rose from ${detail}")
      continue
    fi
    exists=""
    case "${unit}" in
      crates/* | apps/* | packages/* | tools/*)
        exists="$(git ls-tree --full-tree --name-only "${base}^{commit}" -- "${unit}")"
        ;;
      *)
        if [[ "${lang}" == rust ]]; then
          names="${base_rust_names}"
        else
          names="${base_ts_names}"
        fi
        if grep -Fxq -- "${unit}" <<<"${names}"; then
          exists=yes
        fi
        ;;
    esac
    if [[ -n "${exists}" ]]; then
      test_loc_errors+=("${lang}.${unit}: new entry (${detail}) for a package that exists on ${base}; existing packages have no new test budget")
    fi
  done <<<"${test_loc_grew}"
  if ((${#test_loc_errors[@]} > 0)); then
    printf '::error::%s grew relative to %s (test LOC ceilings are shrink-only):\n' "${test_loc_file}" "${base}"
    printf '%s\n' "${test_loc_errors[@]}"
    exit 1
  fi
  echo "${test_loc_file}: no ceiling raised and no entry added for an existing package relative to ${base}."
fi

admit_file="crates/norn-skeleton-guard/law-admit-baseline.json"
if git cat-file -e "${base}:${admit_file}" 2>/dev/null; then
  admit_old="$(git show "${base}:${admit_file}")"
  if ! jq -e --argjson old "${admit_old}" '
    type == "object" and all(to_entries[]; .value <= ($old[.key] // 0))
  ' "${admit_file}" >/dev/null; then
    printf '::error::%s gained entries or raised counts relative to %s.\n' "${admit_file}" "${base}"
    exit 1
  fi
  echo "${admit_file}: no entries added and no count raised relative to ${base}."
fi

if [[ -n ${2:-} ]]; then
  exec "$2" check --root "$PWD" --base "$base"
fi
