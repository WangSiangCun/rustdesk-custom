#!/usr/bin/env bash
set -euo pipefail
set +x
printf '%s\n' '47.103.120.1 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJjNjVKSIuFApxbA9pNBf7IG6VcR/AfZ3DBP0Si6y0/8' > cn-host
cn() {
  ssh -i "$CN_KEY" -o BatchMode=yes -o IdentitiesOnly=yes -o ConnectTimeout=15 -o ServerAliveInterval=20 -o StrictHostKeyChecking=yes -o UpdateHostKeys=no -o GlobalKnownHostsFile=/dev/null -o UserKnownHostsFile="$PWD/cn-host" poolaiweb@47.103.120.1 "$@"
}
cn catalog > current.json
echo CN_CATALOG_READ
cp deploy/jenkins/cn_poolai_catalog.py poolai_catalog.py
cp deploy/jenkins/cn_sync_releases.py sync_releases.py
rm -f delta.tar
echo CN_FETCH_RELEASES
python3 -u - <<'SYNC'
import json, sync_releases
with open('current.json') as f:
    sync_releases.synchronize(json.load(f))
SYNC
echo CN_DELTA_READY
if test -f delta.tar; then
  echo CN_TRANSFER_BYTES "$(stat -c %s delta.tar)"
  digest=$(sha256sum delta.tar | cut -d' ' -f1)
  if [ "$(stat -c %s delta.tar)" -lt 8388608 ]; then
    cn sync "$digest" < delta.tar
  else
    split -n 8 -a 1 -d delta.tar cn-part-
    pids=""
    for i in 0 1 2 3 4 5 6 7; do
      f=cn-part-$i
      hash=$(sha256sum "$f" | cut -d' ' -f1)
      (cn part "$i" "$hash" < "$f" || cn part "$i" "$hash" < "$f") &
      pids="$pids $!"
    done
    failed=0
    for pid in $pids; do wait "$pid" || failed=1; done
    test "$failed" = 0
    echo CN_PARTS_SENT
    cn join "$digest"
    rm -f cn-part-[0-7]
  fi
fi
cn verify
