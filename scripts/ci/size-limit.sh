#!/usr/bin/env bash
set -euo pipefail
size=$(stat -c %s "$1")
echo "$1: $size of at most $2 bytes"
if ((size > $2)); then
  echo "::error::$1 is $size bytes, over its limit of $2"
  exit 1
fi
