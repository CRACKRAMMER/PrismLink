#!/usr/bin/env bash
# On macOS: MACOSX_DEPLOYMENT_TARGET=12.3 bash build-runtime.sh /absolute/build/dir
# Place the supplied source archives under BUILD_DIR/downloads for offline builds.
set -euo pipefail
BUILD_DIR="${1:?pass an absolute build directory}"
: "${MACOSX_DEPLOYMENT_TARGET:?set the minimum supported macOS version}"
[[ "$BUILD_DIR" = /* && "$BUILD_DIR" != / ]] || exit 1
mkdir -p "$BUILD_DIR/downloads"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
prefix="$BUILD_DIR/runtime"
jobs="$(sysctl -n hw.logicalcpu)"
rm -rf "$prefix"
mkdir -p "$prefix/ThirdParty/downloads" "$prefix/ThirdParty/Notices"
cp "$0" "$prefix/ThirdParty/build-runtime.sh"

fetch() {
  local url="$1" hash="$2" license="$3" archive="$BUILD_DIR/downloads/${1##*/}"
  if [ ! -f "$archive" ]; then
    curl -fsSL --retry 3 "$url" -o "$work/archive"
    mv "$work/archive" "$archive"
  fi
  if [ "$(shasum -a 256 "$archive" | awk '{print $1}')" != "$hash" ]; then
    echo "Source checksum mismatch: $archive" >&2
    exit 1
  fi
  tar -xf "$archive" -C "$work"
  cp "$archive" "$prefix/ThirdParty/downloads/"
  cp "$work/$license" "$prefix/ThirdParty/Notices/${license%%/*}.txt"
}

fetch https://downloads.xiph.org/releases/opus/opus-1.6.1.tar.gz \
  6ffcb593207be92584df15b32466ed64bbec99109f007c82205f0194572411a1 opus-1.6.1/COPYING
fetch https://github.com/libsdl-org/SDL/releases/download/release-3.4.20/SDL3-3.4.20.tar.gz \
  f3bb06f55bed9557227a700af2ea62e49497ebdf58037732a731a5fb3ef8581f SDL3-3.4.20/LICENSE.txt
fetch https://downloads.videolan.org/pub/videolan/dav1d/1.5.5/dav1d-1.5.5.tar.xz \
  ca96b1d0ba3f01f55de7231d775892b64994ba061aaeeaaa4f662a390b3abf9e dav1d-1.5.5/COPYING
fetch https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz \
  1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433 ffmpeg-9.1/COPYING.LGPLv2.1

export PKG_CONFIG_LIBDIR="$prefix/lib/pkgconfig"
unset PKG_CONFIG_PATH
export LDFLAGS="-Wl,-headerpad_max_install_names"
cmake_build() {
  local src="$work/$1"
  shift
  cmake -S "$src" -B "$src/build-release" -G Ninja -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_OSX_DEPLOYMENT_TARGET="$MACOSX_DEPLOYMENT_TARGET" \
    -DCMAKE_INSTALL_PREFIX="$prefix" -DCMAKE_INSTALL_LIBDIR=lib -DBUILD_SHARED_LIBS=ON "$@"
  cmake --build "$src/build-release" --parallel "$jobs"
  cmake --install "$src/build-release"
}
cmake_build opus-1.6.1 -DOPUS_BUILD_TESTING=OFF -DOPUS_BUILD_PROGRAMS=OFF
cmake_build SDL3-3.4.20 -DSDL_FRAMEWORK=OFF -DSDL_STATIC=OFF -DSDL_SHARED=ON \
  -DSDL_TESTS=OFF -DSDL_TEST_LIBRARY=OFF
meson setup "$work/dav1d" "$work/dav1d-1.5.5" --prefix "$prefix" --libdir lib \
  --buildtype release --wrap-mode=nodownload -Denable_tools=false -Denable_tests=false
meson install -C "$work/dav1d"

cd "$work/ffmpeg-9.1"
./configure --prefix="$prefix" --install-name-dir=@rpath --disable-autodetect \
  --enable-shared --disable-static --disable-programs --disable-doc --disable-network \
  --disable-avfilter --disable-avdevice --disable-encoders --disable-decoders \
  --enable-decoder=h264,hevc,av1,libdav1d --enable-libdav1d --enable-videotoolbox \
  --disable-demuxers --disable-muxers --enable-muxer=matroska,mp4 \
  --disable-protocols --enable-protocol=file --disable-debug
for component in H264_DECODER HEVC_DECODER AV1_DECODER LIBDAV1D_DECODER \
    H264_VIDEOTOOLBOX_HWACCEL HEVC_VIDEOTOOLBOX_HWACCEL AV1_VIDEOTOOLBOX_HWACCEL \
    EXTRACT_EXTRADATA_BSF FILE_PROTOCOL MATROSKA_MUXER MP4_MUXER; do
  grep -qx "#define CONFIG_${component} 1" config_components.h || {
    echo "Missing FFmpeg component: $component" >&2
    exit 1
  }
done
make -j"$jobs"
make install
