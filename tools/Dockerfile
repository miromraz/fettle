FROM debian:trixie
RUN dpkg --add-architecture arm64 && apt-get update && apt-get install -y --no-install-recommends \
  ca-certificates curl gcc g++ libc6-dev crossbuild-essential-arm64 pkg-config git \
  libgtk-4-dev libadwaita-1-dev libgtk-4-dev:arm64 libadwaita-1-dev:arm64 \
  sway grim wtype dbus fonts-inter fonts-cantarell adwaita-icon-theme libgl1-mesa-dri libegl1 python3-minimal && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal -c clippy -c rustfmt -t aarch64-unknown-linux-gnu && chmod -R a+rwX /opt/cargo /opt/rustup
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
  PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_PATH_aarch64_unknown_linux_gnu=/usr/lib/aarch64-linux-gnu/pkgconfig:/usr/share/pkgconfig
# For the test that plays the reference clips, and for `build.sh source` and `build.sh flatpak`.
RUN apt-get update && apt-get install -y --no-install-recommends dpkg-dev gstreamer1.0-plugins-base gstreamer1.0-plugins-good flatpak appstream-compose gnupg librsvg2-common && rm -rf /var/lib/apt/lists/*
