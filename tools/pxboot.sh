#!/bin/bash
# pxboot.sh: reboot the phone over the USB debug shell (reboot -f -n: no sync, which can hang, but a
# clean device shutdown, which flushes the UFS write cache; sysrq-b would lose it), wait for it to return
W=3 "$(dirname "$0")/pxn.sh" '/pxt/reboot -f -n' >/dev/null 2>&1
sleep 10
for i in $(seq 1 50); do # the host side needs 10.0.0.1/24 on the RNDIS interface (README)
	sleep 3
	ping -c1 -W1 10.0.0.2 >/dev/null 2>&1 && { echo "up ~$((10+i*3))s"; exit 0; }
done
echo "phone did not come back"; exit 1
