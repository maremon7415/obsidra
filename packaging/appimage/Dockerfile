# The build system with what the AppImage carries along: its parts are copied out of this image.
FROM obsidra-build
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    squashfs-tools zstd zip \
    libgtk-4-media-gstreamer gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav \
    gstreamer1.0-pulseaudio gstreamer1.0-alsa gstreamer1.0-pipewire \
    libvte-2.91-gtk4-0 libsqlite3-0 librsvg2-common webp-pixbuf-loader heif-gdk-pixbuf libheif-plugin-libde265 libavif-gdk-pixbuf \
    ibus-gtk4 fcitx5-frontend-gtk4 python3-minimal \
    libgles2 libopengl0 gvfs dconf-gsettings-backend gsettings-desktop-schemas shared-mime-info fonts-dejavu-core \
    && rm -rf /var/lib/apt/lists/*
