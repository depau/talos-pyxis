#!/bin/bash
# pxput.sh <local> <remote-path>: copy a file into the phone over RNDIS (debug net shell), verify md5
set -e
src=$1; dst=$2; port=$((20000 + RANDOM % 10000))
W=5 "$(dirname "$0")/pxn.sh" "rm -f $dst; (nc -l -p $port < /dev2/null > $dst 2>/dev2/null &); sleep 1" >/dev/null
timeout 120 nc -N 10.0.0.2 $port < "$src"
sleep 2
remote=$(W=30 "$(dirname "$0")/pxn.sh" "md5sum $dst" | awk '{print $1}' | tail -1)
local=$(md5sum < "$src" | awk '{print $1}')
[ "$remote" = "$local" ] && echo "ok $dst $local" || { echo "MISMATCH $dst remote=$remote local=$local"; exit 1; }
