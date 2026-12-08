#!/bin/bash
# pxn.sh 'cmd': run cmd in the phone's RNDIS debug shell (port 2323)
printf '%s\nexit\n' "$*" | timeout "${W:-30}" nc -N 10.0.0.2 2323
