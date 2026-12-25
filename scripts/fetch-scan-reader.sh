#!/usr/bin/env bash
# Downloads the two PaddleOCR models (Apache 2.0, about 10 MB) that Keel is built
# with to read scans and photos. Fixed versions, checked before use.
set -euo pipefail

dir="$(cd "$(dirname "$0")/.." && pwd)/crates/keel-core/scan-reader"
mkdir -p "$dir"

check() {
  if command -v sha256sum >/dev/null; then
    [ "$(sha256sum < "$1" | cut -d' ' -f1)" = "$2" ]
  else
    [ "$(shasum -a 256 < "$1" | cut -d' ' -f1)" = "$2" ]
  fi
}

fetch() {
  local file="$dir/$1" repo="$2" revision="$3" sha="$4"
  if [ -f "$file" ] && check "$file" "$sha"; then
    return
  fi
  echo "==> downloading $1"
  curl -fsSL --retry 5 --retry-all-errors -o "$file.part" \
    "https://huggingface.co/PaddlePaddle/$repo/resolve/$revision/inference.onnx"
  if ! check "$file.part" "$sha"; then
    rm -f "$file.part"
    echo "$1 is not the expected file" >&2
    exit 1
  fi
  mv "$file.part" "$file"
}

fetch find-lines.onnx PP-OCRv6_tiny_det_onnx 2ba1506c0380b8f0b03dd142459aac66d4421f6c \
  193bab7a04fca699a6c82e6abb5b81bdb28177f0abd4062552b04908dafb19f8
fetch read-line.onnx latin_PP-OCRv5_mobile_rec_onnx 89d3a50e2c27e2e7cceeab0e944c25c807d5db4f \
  7888113072263cb471b93f66dd5e2ad70548dc526fa1ace760d0d973dd121498
