#!/usr/bin/env bash
# Read remote cache secrets from the configured OIDC secret store into this step's outputs.
# Usage in a job with id-token: write:
#   OIDC_VAULT_API=… OIDC_IDENTITY_ID=… OIDC_PROJECT_ID=… bash scripts/ci/oidc-secrets.sh <env> <path> NAME…
# Each NAME becomes the output `name` (lower case). Every value is checked (non-empty, one line) and
# masked before any is written, and the outputs are written at once or not at all; bearers reach
# curl on stdin, never argv. Fails closed: a missing variable, token or secret exits 1.
# `--optional` first: any failure (unset variables, no token, a refused read) warns and exits 0
# without writing an output, for a step whose job runs on without the credential.
set -euo pipefail
optional=0
[ "${1:-}" != --optional ] || { optional=1; shift; }
fail() {
  if ((optional)); then echo "::warning::oidc-secrets: $1; continuing without it"; exit 0; fi
  echo "::error::oidc-secrets: $1" >&2
  exit 1
}
one_line() { [[ -n $1 && $1 != *$'\n'* && $1 != *$'\r'* ]]; }
# Workflow-command data is percent-decoded by the runner: escape `%` so the mask is the value itself.
mask() { echo "::add-mask::${1//%/%25}"; }
[ $# -ge 3 ] || fail "usage: oidc-secrets.sh [--optional] <env> <path> NAME…"
environment=$1 path=$2
shift 2
for name in "$@"; do [[ $name =~ ^[A-Z][A-Z0-9_]*$ ]] || fail "not a secret name: $name"; done
one_line "${OIDC_VAULT_API:-}" && one_line "${OIDC_IDENTITY_ID:-}" && one_line "${OIDC_PROJECT_ID:-}" ||
  fail "set OIDC_VAULT_API, OIDC_IDENTITY_ID and OIDC_PROJECT_ID, one line each"
[[ $OIDC_VAULT_API == https://* ]] || fail "OIDC_VAULT_API must use https://"
[ -n "${ACTIONS_ID_TOKEN_REQUEST_URL:-}" ] || fail "no OIDC token: the job needs permissions: id-token: write (a fork gets none)"
api=${OIDC_VAULT_API%/}
jwt=$(printf 'header = "Authorization: bearer %s"\n' "$ACTIONS_ID_TOKEN_REQUEST_TOKEN" |
  curl -fsS --max-time 30 -K - "$ACTIONS_ID_TOKEN_REQUEST_URL&audience=https://github.com/Norn-cloud" | jq -er .value) ||
  fail "the GitHub OIDC token request failed"
one_line "$jwt" || fail "the GitHub OIDC token is not one line"
mask "$jwt"
token=$(jq -cn --arg id "$OIDC_IDENTITY_ID" --arg jwt "$jwt" '{identityId: $id, jwt: $jwt}' |
  curl -fsS --max-time 30 -H 'content-type: application/json' --data @- "$api/v1/auth/oidc-auth/login" | jq -er .accessToken) ||
  fail "the OIDC secret store login failed"
one_line "$token" || fail "the OIDC access token is not one line"
mask "$token"
secrets=$(printf 'header = "Authorization: Bearer %s"\n' "$token" |
  curl -fsS --max-time 30 -K - -G --data-urlencode "workspaceId=$OIDC_PROJECT_ID" --data-urlencode "environment=$environment" \
    --data-urlencode "secretPath=$path" "$api/v3/secrets/raw") || fail "the secret store read of $environment $path failed"
# The whole set is checked in jq on the raw JSON first: each name exactly once, a non-empty string
# with no CR, LF or NUL. Nothing is masked or written unless every value passes, and no value can be
# changed by the shell (command substitution would strip a trailing LF).
jq -e --args '. as $raw | ($raw.secrets | type) == "array" and all($ARGS.positional[];
  . as $key | [$raw.secrets[] | select(.secretKey == $key) | .secretValue]
  | length == 1 and (.[0] | type) == "string" and (.[0] | length) > 0 and (.[0] | test("[\r\n]") | not) and (.[0] | explode | any(. == 0) | not))' \
  "$@" <<<"$secrets" > /dev/null ||
  fail "each of $* must be in $environment $path exactly once, a non-empty single line without NUL"
outputs=''
values=()
for name in "$@"; do
  values+=("$(jq -r --arg key "$name" '.secrets[] | select(.secretKey == $key) | .secretValue' <<<"$secrets")")
done
for value in "${values[@]}"; do mask "$value"; done
for i in "${!values[@]}"; do
  name=${@:i+1:1}
  outputs+="$(tr '[:upper:]' '[:lower:]' <<<"$name")=${values[i]}"$'\n'
done
printf '%s' "$outputs" >> "${GITHUB_OUTPUT:?}"
echo "oidc-secrets: read $# secret(s) from $environment $path"
