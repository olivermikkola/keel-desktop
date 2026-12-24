#!/usr/bin/env bash
# Reads a Finnish sentence aloud with the built programs and listens to the result.
# Usage: scripts/check-speech-tools.sh <work-dir>   (downloads 0.7 GB of models into it)
set -euo pipefail
cd "$1"
exe=""; [ -f keel-speech/listen/parakeet-cli.exe ] && exe=.exe
get() { # file sha256 url
  [ -f "$1" ] || curl --fail --location --silent --show-error --retry 3 -o "$1" "$3"
  sum=$( (sha256sum "$1" 2>/dev/null || shasum -a 256 "$1") | cut -d' ' -f1)
  [ "$sum" = "$2" ] || { echo "wrong checksum: $1"; exit 1; }
}
# Letters like ä are common in Finnish user names, so also in the path to the files.
mkdir -p "Työ pöytä"
voice="Työ pöytä/fi_FI-harri-medium.onnx"
voices=https://huggingface.co/rhasspy/piper-voices/resolve/97f2183611472245675bc257b5849a85ad0e853e
get "$voice" 315cd970fc5e3dbae98998cbe9926527196c0a3ebdc7e02e21bd9e7325fd085b "$voices/fi/fi_FI/harri/medium/fi_FI-harri-medium.onnx"
curl --fail --location --silent --show-error --retry 3 -o "$voice.json" "$voices/fi/fi_FI/harri/medium/fi_FI-harri-medium.onnx.json"
model="Työ pöytä/parakeet.bin"
get "$model" 4d64e9e96c2792186d072fde0034df0ad670cf680a2f53069052ead827fd600e \
  https://huggingface.co/ggml-org/parakeet-GGUF/resolve/35156454d1a39de06863303dd209fd2bed6ee079/ggml-parakeet-tdt-0.6b-v3-q8_0.bin

# Piper varies its speech a little each time; without that, every run is the same.
echo "Kokous on tiistaina 14. tammikuuta kello 9.30. Yöllä satoi lunta." |
  "keel-speech/piper/bin/piper_exe$exe" --model "$voice" \
    --espeak_data keel-speech/piper/share/espeak-ng-data -f "Työ pöytä/ääni.wav" \
    --noise_scale 0 --noise_w 0
heard=$("keel-speech/listen/parakeet-cli$exe" -np -t 4 -m "$model" -f "Työ pöytä/ääni.wav" 2>/dev/null)
echo "Heard: $heard"
for word in tiistaina 14 9.30 satoi lunta; do
  case "$heard" in *"$word"*) ;; *) echo "Missing: $word"; exit 1 ;; esac
done
echo PASS
