#!/bin/sh
# Cluster health dot for the sidebar (waybar JSON), from the dashboard service.
wget -q -T 3 -O - http://dashboard.desktop.svc.cluster.local/api/health 2>/dev/null \
	|| printf '%s\n' '{"text": "\uf111", "class": "down"}'
