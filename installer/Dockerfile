# Upgrade image for `talosctl upgrade --image` and tuppr: Talos runs /bin/installer from it (see installer).
# Build context: this directory with out/boot.img and out/rootfs.sqsh copied in (`./build.sh installer`).
FROM alpine:3.23
# blkid: partition names from the GPT
RUN apk add --no-cache blkid
COPY installer /bin/installer
COPY boot.img rootfs.sqsh /usr/install/pyxis/
