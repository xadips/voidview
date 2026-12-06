FROM ubuntu:22.04

RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential ca-certificates curl dbus desktop-file-utils fontconfig git jq libclang-dev libfontconfig1-dev libglib2.0-bin libpipewire-0.3-dev \
    libvulkan1 libwayland-dev libxkbcommon-dev mesa-vulkan-drivers pkg-config sway swaybg \
    && rm -rf /var/lib/apt/lists/*

ENV RUSTUP_HOME=/opt/rustup
ENV CARGO_HOME=/opt/cargo
ENV PATH=/opt/cargo/bin:$PATH
COPY rust-toolchain.toml /opt/voidview/rust-toolchain.toml
WORKDIR /opt/voidview
RUN curl --proto '=https' --tlsv1.2 -fsSLo /tmp/rustup.sh https://sh.rustup.rs \
    && sh /tmp/rustup.sh --profile minimal --default-toolchain none -y \
    && rustup toolchain install && rm /tmp/rustup.sh

ARG USER_ID
ARG GROUP_ID
RUN groupadd --gid "$GROUP_ID" release \
    && useradd --uid "$USER_ID" --gid "$GROUP_ID" --home-dir /work/home release

ENV CARGO_HOME=/work/cargo
ENV CARGO_TARGET_DIR=/work/rust-target
ENV HOME=/work/home
