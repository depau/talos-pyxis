#!/bin/bash
# pxflash.sh <image> <partname>...: write an image to the phone's partitions from a privileged pod on the phone
# (KUBECONFIG pointing at a cluster the phone is in; PXFLASH_NODE its node name, default pokey; a taint
# depau.eu/dedicated=<node> is tolerated), verify it from disk, then remove the pod. Partitions are looked up by
# their GPT name (boot, recovery, rawdump), never by number. Reboot afterwards with `talosctl reboot`: its clean
# shutdown flushes the UFS write cache.
set -euo pipefail
img=$1; shift
: "${KUBECONFIG:?point KUBECONFIG at a cluster the phone is in}"
node=${PXFLASH_NODE:-pokey}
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
  nodeSelector: { kubernetes.io/hostname: $node }  # only ever the phone: these partition names exist elsewhere too
  tolerations:  # its dedicated taint, and a cordon: a drained node is the usual one to flash
    - { key: depau.eu/dedicated, value: $node, effect: NoSchedule }
    - { key: node.kubernetes.io/unschedulable, effect: NoSchedule }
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
		# names from the GPT: the kernel's PARTNAME is gone for partitions Talos re-added through BLKPG
		apk add -q blkid >/dev/null
		dev=
		for d in /sys/class/block/*/partition; do
			d=\$(basename \$(dirname \$d))
			[ \"\$(blkid -p -o value -s PART_ENTRY_NAME /dev/\$d)\" = $part ] && dev=\$d
		done
		[ -n \"\$dev\" ] || { echo 'no partition named $part'; exit 1; }
		dd if=/tmp/img of=/dev/\$dev bs=1M conv=fsync 2>/dev/null
		echo 3 > /proc/sys/vm/drop_caches
		got=\$(dd if=/dev/\$dev bs=4096 count=$blocks 2>/dev/null | md5sum | cut -d' ' -f1)
		[ \"\$got\" = $sum ] && echo \"ok $part (/dev/\$dev) $sum\" || { echo \"MISMATCH $part \$got\"; exit 1; }"
done
