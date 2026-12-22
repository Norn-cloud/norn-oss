#!/bin/bash
set -euo pipefail
chmod +x norn old/norn; exe=$PWD/norn; old=$PWD/old/norn; cd "$(dirname "$0")"
gcc -O2 -shared -fPIC -o shim.so shim.c -lpthread
gcc -O2 -shared -fPIC -o prof.so shim.c prof.c -lpthread -ldl
bun gen.ts 16
"$exe" compile neutral.ts --org practice --env local --no-cache --out neutral.json
export SOURCE=$PWD/neutral.ts ARTIFACTS=$PWD/neutral.json ROLES=member,owner,admin,clerk
export LOAD='{"act":"depot.receive0","ids":{"bin":"b$i"},"input":{"qty":7},"n":400,"read":"/v1/objects/depot.Bin0?limit=50"}'
nproc
case $1 in
decisions)
  bun gen3.ts; bun decisions.ts "$old" old | tee old.log; bun decisions.ts "$exe" new | tee new.log
  cp decisions-old.txt old-decisions.log; cp decisions-new.txt new-decisions.log
  cmp decisions-old.txt decisions-new.txt && echo "every decision is the same" ;;
restart)
  bun gen3.ts; export SOURCE=$PWD/dec ROLES=clerk,keeper,checker TYPES=area0.Bin0,area1.Bin1,area7.Bin1
  LOAD='{"act":"area0.receive0","ids":{"bin":"b$i"},"input":{"who":"owner"}}' bun restart.ts "$old" "$exe" | tee restart.log ;;
fixed)
  for r in 1 2 3; do for e in old new; do
    b=$exe; [[ $e == old ]] && b=$old
    echo "=== $e run $r"; NOSHIM=1 bun probe.ts "$b" "$e-$r" none 2>&1 | tee "$e-$r.log"
  done; done ;;
large)
  bun gen2.ts 20 7 big; wc -c big/*.ts | tail -1
  "$exe" compile big --org practice --env local --no-cache --out big.json; ls -la big.json
  export SOURCE=$PWD/big ARTIFACTS=$PWD/big.json ROLES=member,owner,admin,clerk,keeper,checker PUBLISH=3
  export LOAD='{"act":"area0.receive0","ids":{"bin":"b$i"},"input":{"qty":7,"note":"n"},"n":100,"read":"/v1/objects/area0.Bin0?limit=50"}'
  for r in 1 2; do for e in old new; do
    b=$exe; [[ $e == old ]] && b=$old
    echo "=== $e run $r"; NOSHIM=1 bun probe.ts "$b" "$e-$r" none 2>&1 | tee "$e-$r.log"
  done; done ;;
publish)
  bun gen2.ts 20 7 big
  "$exe" compile big --org practice --env local --no-cache --out big.json
  export SOURCE=$PWD/big ARTIFACTS=$PWD/big.json ROLES=member,owner,admin,clerk,keeper,checker NOSHIM=1
  unset LOAD; export WRITES=0
  PUBLISH=4 bun probe.ts "$exe" times none 2>&1 | tee times.log
  sudo apt-get update -q > /dev/null; sudo apt-get install -y -q linux-tools-common "linux-tools-$(uname -r)" > /dev/null
  PERF=1 PUBLISH=2 bun probe.ts "$exe" perf none 2>&1 | tee perf-run.log
  ls -la perf.data
  sudo perf script -i perf.data --no-inline -F comm,tid,time,ip,sym 2>/dev/null | python3 -I fold.py > stacks.log
  wc stacks.log ;;
arenas)
  for r in 1 2 3; do for a in unset 2 1; do
    echo "=== arenas $a run $r"
    if [[ $a == unset ]]; then unset MALLOC_ARENA_MAX; else export MALLOC_ARENA_MAX=$a; fi
    TRIM=1 bun probe.ts "$exe" "a$a-$r" none 2>&1 | tee "a$a-$r.log"
  done; done ;;
sites)
  SHIM=$PWD/prof.so DUMP=1 bun probe.ts "$exe" sites none | tee sites.log
  python3 sym.py sites.prof "$exe" | tee sites.sym.log ;;
allocators)
  sudo apt-get install -y -q libjemalloc2 libmimalloc2.0 libmimalloc3 > /dev/null 2>&1 || sudo apt-get install -y -q libjemalloc2 libmimalloc2.0 > /dev/null
  J=$(ls /usr/lib/x86_64-linux-gnu/libjemalloc.so.2); M=$(ls /usr/lib/x86_64-linux-gnu/libmimalloc.so.2* | head -1); echo "$J $M"
  for r in 1 2; do
    bun probe.ts "$exe" "glibc-$r" none 2>&1 | tee "glibc-$r.log"
    for c in background_thread:true,dirty_decay_ms:1000,muzzy_decay_ms:0 background_thread:true,narenas:2,dirty_decay_ms:1000,muzzy_decay_ms:0 background_thread:true; do
      echo "=== jemalloc $c run $r"; MALLOC_CONF=$c NOSHIM=1 PRE=$J bun probe.ts "$exe" "je-$r" none 2>&1 | tee "je-$r-${c//[:,]/_}.log"
    done
    for c in 10 0; do echo "=== mimalloc purge $c run $r"; MIMALLOC_PURGE_DELAY=$c NOSHIM=1 PRE=$M bun probe.ts "$exe" "mi-$r" none 2>&1 | tee "mi-$r-$c.log"; done
  done ;;
history-restart)
  export NOSHIM=1 PUBLISH=1
  MANY=30000 KEEP=$PWD/many.db bun probe.ts "$old" h1 none 2>&1 | tee h1.log; ls -la many.db*
  unset SOURCE
  for e in old new; do
    b=$exe; [[ $e == old ]] && b=$old
    echo "=== restart on $e"; MANY=10 LOAD="${LOAD//b\$i/z$e\$i}" bun probe.ts "$b" "h3-$e" many.db 2>&1 | tee "h3-$e.log"
  done ;;
esac
