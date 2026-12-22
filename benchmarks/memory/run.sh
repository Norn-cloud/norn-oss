#!/bin/bash
set -euo pipefail
chmod +x norn; exe=$PWD/norn; cd "$(dirname "$0")"
gcc -O2 -shared -fPIC -o shim.so shim.c -lpthread
gcc -O2 -shared -fPIC -o prof.so shim.c prof.c -lpthread -ldl
bun gen.ts 16
"$exe" compile neutral.ts --org practice --env local --no-cache --out neutral.json
export SOURCE=$PWD/neutral.ts ARTIFACTS=$PWD/neutral.json ROLES=member,owner,admin,clerk
export LOAD='{"act":"depot.receive0","ids":{"bin":"b$i"},"input":{"qty":7},"n":400,"read":"/v1/objects/depot.Bin0?limit=50"}'
nproc
case $1 in
arenas)
  for r in 1 2 3; do for a in unset 2 1; do
    echo "=== arenas $a run $r"
    if [[ $a == unset ]]; then unset MALLOC_ARENA_MAX; else export MALLOC_ARENA_MAX=$a; fi
    TRIM=1 bun probe.ts "$exe" "a$a-$r" none 2>&1 | tee "a$a-$r.log"
  done; done ;;
sites)
  SHIM=$PWD/prof.so DUMP=1 bun probe.ts "$exe" sites none | tee sites.log
  python3 sym.py sites.prof "$exe" | tee sites.sym.log ;;
history)
  MANY=30000 TRIM=1 PUBLISH=1 bun probe.ts "$exe" h1 none | tee h1.log
  SHIM=$PWD/prof.so DUMP=1 MANY=30000 PUBLISH=1 KEEP=$PWD/many.db bun probe.ts "$exe" h2 none | tee h2.log
  python3 sym.py h2.prof "$exe" | tee h2.sym.log
  MANY=10 PUBLISH=1 TRIM=1 LOAD="${LOAD//b\$i/z\$i}" bun probe.ts "$exe" h3 many.db | tee h3.log ;;
esac
