#!/usr/bin/env bash
# Builds the two programs Voice uses, unchanged, from pinned sources:
#   piper-tts (reads aloud, GPL-3.0) and parakeet-cli from whisper.cpp (listens, MIT).
# Keel starts them as separate programs. The archive holds their licences, and the
# source archive next to it holds everything needed to build Piper again.
# Usage: scripts/build-speech-tools.sh <work-dir> <platform>   e.g. ~/scratch/speech linux-x86_64
set -euo pipefail

PIPER_COMMIT=d38c23a6bfcd8f35341a01f44136883a622402bd   # v1.9.2
WHISPER_COMMIT=5eaee0cc9024eb9e9a99469199920c8b7f5cb9ec # b5907

mkdir -p "$1"
work=$(cd "$1" && pwd)
platform=$2
out="$work/keel-speech"
rm -rf "$out"
mkdir -p "$out/licenses"

fetch() { # url commit dir
  [ -d "$3/.git" ] || git init -q "$3"
  git -C "$3" fetch -q --depth 1 "$1" "$2"
  git -C "$3" checkout -q FETCH_HEAD
}
fetch https://github.com/OHF-Voice/piper1-gpl "$PIPER_COMMIT" "$work/piper"
fetch https://github.com/ggml-org/whisper.cpp "$WHISPER_COMMIT" "$work/whisper"

case "$platform" in
  macos-*)
    rpath='@executable_path/../lib'
    whisper_flags=(-DBUILD_SHARED_LIBS=OFF)
    ;;
  *)
    rpath='$ORIGIN/../lib'
    # One build for old and new processors: the fitting one is chosen at start.
    whisper_flags=(-DBUILD_SHARED_LIBS=ON -DGGML_BACKEND_DL=ON -DGGML_CPU_ALL_VARIANTS=ON)
    ;;
esac

cmake -S "$work/piper/libpiper" -B "$work/piper-build" -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_INSTALL_PREFIX="$out/piper" -DCMAKE_INSTALL_RPATH="$rpath"
cmake --build "$work/piper-build" --config Release --parallel 4
cmake --install "$work/piper-build" --config Release
rm -rf "$out/piper/include"

cmake -S "$work/whisper" -B "$work/whisper-build" -DCMAKE_BUILD_TYPE=Release \
  -DGGML_NATIVE=OFF -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_SERVER=OFF \
  -DCMAKE_BUILD_RPATH_USE_ORIGIN=ON "${whisper_flags[@]}"
cmake --build "$work/whisper-build" --config Release --parallel 4 --target parakeet-cli
# The processor versions are loaded at start, so parakeet-cli does not pull them in.
case "$platform" in macos-*) ;; *) cmake --build "$work/whisper-build" --config Release --parallel 4 --target ggml ;; esac
mkdir -p "$out/listen"
bin="$work/whisper-build/bin"
[ -d "$bin/Release" ] && bin="$bin/Release"
find "$bin" -maxdepth 1 \( -name 'parakeet-cli' -o -name 'parakeet-cli.exe' -o -name '*.so*' -o -name '*.dll' \) \
  -exec cp -P {} "$out/listen/" \;

cp "$work/piper/COPYING" "$out/licenses/piper-GPL-3.0.txt"
cp "$work"/piper/licenses/* "$out/licenses/"
cp "$work/whisper/LICENSE" "$out/licenses/whisper.cpp-MIT.txt"
espeak="$work/piper-build/espeak_ng/src/espeak_ng_external"
cp "$espeak/COPYING" "$out/licenses/espeak-ng-GPL-3.0.txt"
jtalk="$work/piper-build/open_jtalk/src/openjtalk_external"
find "$jtalk" -maxdepth 2 -iname 'COPYING*' -exec cp {} "$out/licenses/open_jtalk-BSD.txt" \;
find "$work/piper/libpiper/lib" -maxdepth 2 -name LICENSE -exec cp {} "$out/licenses/onnxruntime-MIT.txt" \;
find "$work/piper/libpiper/lib" -maxdepth 2 -name ThirdPartyNotices.txt -exec cp {} "$out/licenses/onnxruntime-parts.txt" \;
cat > "$out/README.txt" <<TXT
Two programs that Keel Desktop starts for Voice. Built unchanged by
scripts/build-speech-tools.sh in https://github.com/olivermikkola/keel-desktop

piper/   Piper 1.9.2 with espeak-ng, GPL-3.0. https://github.com/OHF-Voice/piper1-gpl
         Commit $PIPER_COMMIT
         The source code is in keel-speech-source.tar.gz in the same release.
listen/  parakeet-cli from whisper.cpp, MIT. https://github.com/ggml-org/whisper.cpp
         Commit $WHISPER_COMMIT
TXT

tar czf "$work/keel-speech-$platform.tar.gz" -C "$work" keel-speech
if [ "$platform" = linux-x86_64 ]; then
  cp "${BASH_SOURCE[0]}" "$work/build-speech-tools.sh"
  tar czf "$work/keel-speech-source.tar.gz" --exclude=.git --exclude=piper/libpiper/lib --exclude=piper/libpiper/download -C "$work" build-speech-tools.sh \
    piper -C "$work/piper-build/espeak_ng/src" espeak_ng_external -C "$work/piper-build/open_jtalk/src" openjtalk_external
fi
ls -l "$work"/keel-speech-*.tar.gz
