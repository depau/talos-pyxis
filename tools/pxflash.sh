#!/bin/bash
# pxflash.sh <image> <partname>...: write an image to the phone's partitions from a privileged pod (needs the
# phone's own cluster; KUBECONFIG pointing at it), verify it from disk, then remove the pod. Partitions are
# looked up by GPT name (boot, recovery, rawdump), never by number. Reboot afterwards with `talosctl reboot`:
# its clean shutdown flushes the UFS write cache.
set -euo pipefail
img=$1; shift
: "${KUBECONFIG:?point KUBECONFIG at the cluster running on the phone}"
ns=pxflash pod=pxflash
kubectl apply -f - >/dev/null <<YAML
apiVersion: v1
kind: Namespace
metadata:
  name: $ns
  labels: { pod-security.kubernetes.io/enforce: privileged }
---
apiVersion: v1
kind: Pod
metadata: { name: $pod, namespace: $ns }
spec:
  restartPolicy: Never
  terminationGracePeriodSeconds: 0  # sleep as PID 1 ignores SIGTERM
  containers:
    - name: f
      image: alpine:3.22
      command: ["sleep", "3600"]
      securityContext: { privileged: true }
      volumeMounts: [{ name: dev, mountPath: /dev }]
  volumes: [{ name: dev, hostPath: { path: /dev } }]
YAML
trap 'kubectl -n $ns delete pod $pod >/dev/null' EXIT
kubectl -n $ns wait --for=condition=Ready pod/$pod --timeout=120s >/dev/null
kubectl -n $ns cp "$img" $pod:/tmp/img
sum=$(md5sum < "$img" | cut -d' ' -f1) blocks=$(( $(stat -c %s "$img") / 4096 ))
for part in "$@"; do
	kubectl -n $ns exec $pod -- sh -euc "
		dev=\$(grep -l '^PARTNAME=$part\$' /sys/class/block/*/uevent | head -1 | xargs dirname | xargs basename)
		[ -n \"\$dev\" ] || { echo 'no partition named $part'; exit 1; }
		dd if=/tmp/img of=/dev/\$dev bs=1M conv=fsync 2>/dev/null
		echo 3 > /proc/sys/vm/drop_caches
		got=\$(dd if=/dev/\$dev bs=4096 count=$blocks 2>/dev/null | md5sum | cut -d' ' -f1)
		[ \"\$got\" = $sum ] && echo \"ok $part (/dev/\$dev) $sum\" || { echo \"MISMATCH $part \$got\"; exit 1; }"
done
