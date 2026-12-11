# Everything the dashboard's pods run: compositor + bar, light-sensor daemon, web kiosk, cluster dashboards and a
# TRMNL client (app/, in /usr/share/pyxis-dashboard), the icons and an icon font for the bar, and the wallpaper.
# The compositor's configuration comes from the deployment (chart/).

# icon font and wallpaper, from their sources
FROM alpine:3.23 AS assets
RUN apk add --no-cache python3 py3-fonttools rsvg-convert
COPY icons /src/icons
COPY wallpaper.svg wallpaper.py /src/
# the wallpaper for each bar position: landscape with the sidebar, portrait with the bar on top
RUN python3 /src/icons/font.py /PyxisIcons.ttf && \
	rsvg-convert -w 2340 -h 1080 /src/wallpaper.svg -o /wallpaper-left.png && \
	python3 /src/wallpaper.py /src/wallpaper.svg /src/wallpaper-top.svg && \
	rsvg-convert -w 1080 -h 2340 /src/wallpaper-top.svg -o /wallpaper-top.png

FROM alpine:3.23
RUN apk add --no-cache \
	sway waybar swaybg foot grim xkeyboard-config \
	font-inter font-awesome-free font-awesome-brands font-noto-emoji font-dejavu \
	mesa-dri-gallium mesa-egl mesa-gbm mesa-gles \
	libssc \
	python3 py3-gobject3 gtk+3.0 webkit2gtk-4.1 dbus tzdata
COPY --from=assets /PyxisIcons.ttf /usr/share/fonts/pyxis/
# the power menu's reboot and power off, through the Talos API
COPY --from=ghcr.io/siderolabs/talosctl:v1.14.7 /talosctl /usr/local/bin/talosctl
COPY --from=assets /wallpaper-left.png /wallpaper-top.png /usr/share/pyxis-dashboard/
COPY icons/*.svg /usr/share/pyxis-dashboard/icons/
COPY app /usr/share/pyxis-dashboard/app
RUN fc-cache -f /usr/share/fonts/pyxis
