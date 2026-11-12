#!/usr/bin/env bash
# System libraries and tools needed to build CrabCord on Debian/Ubuntu.
# nasm is for FFmpeg, which is compiled as part of the build.
set -euo pipefail

sudo apt-get update
sudo apt-get install -y \
  gcc g++ clang libclang-dev cmake pkg-config \
  libfontconfig-dev libwayland-dev libxkbcommon-x11-dev libx11-xcb-dev \
  libxcb1-dev libxcb-randr0-dev libxcb-shm0-dev libxrandr-dev \
  libwebkit2gtk-4.1-dev libssl-dev libzstd-dev libdbus-1-dev \
  libasound2-dev libpipewire-0.3-dev libgbm-dev libegl-dev \
  libv4l-dev libvulkan1 nasm make perl git
