# The oldest system Obsidra supports. What is built here runs on anything newer.
FROM ubuntu:24.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential curl ca-certificates git pkg-config libgtk-4-dev libadwaita-1-dev \
    desktop-file-utils appstream rpm file && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rust CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal && chmod -R a+rwX /opt/rust /opt/cargo
WORKDIR /src
