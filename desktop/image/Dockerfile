# Everything the phone's desktop pods run: compositor + bar, light-sensor daemon, web kiosk, dashboard.
# Code and configuration come from ConfigMaps (desktop/deploy), so they change without rebuilding this.
FROM alpine:3.23
RUN apk add --no-cache \
	sway waybar swaybg foot grim xkeyboard-config \
	font-inter font-awesome-free font-noto-emoji font-dejavu \
	mesa-dri-gallium mesa-egl mesa-gbm mesa-gles \
	libssc \
	python3 py3-gobject3 gtk+3.0 webkit2gtk-4.1 dbus
