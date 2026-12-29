# Keel Desktop

[![CI](https://github.com/olivermikkola/keel-desktop/actions/workflows/ci.yml/badge.svg)](https://github.com/olivermikkola/keel-desktop/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/olivermikkola/keel-desktop)](https://github.com/olivermikkola/keel-desktop/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**An AI assistant that runs on your own computer.** Ask questions, work through
a folder of files, make spreadsheets and slides, or change code. The model runs
on your machine: no account, no subscription, and no cloud fallback.

**[Download for Mac, Windows or Linux](https://moesystems.com/keel/desktop/)** · [All releases](https://github.com/olivermikkola/keel-desktop/releases)

![Work mode: Keel has read a CSV of orders and made an Excel file, which waits for approval next to a preview](docs/work-mode.webp)

## Get started

1. Install Keel and choose **Set up my AI**. It picks a model that fits your computer and downloads it.
2. Ask something in **Chat**, open a folder in **Work**, or open a Git repository in **Code**.

Already have a model? Drop a `.gguf` file on the window, or connect Ollama,
LM Studio or any OpenAI-compatible server.

## What it does

- **Chat** answers questions about PDFs, Word, Excel and PowerPoint files, scans and photos.
- **Work** reads and searches a whole folder, and makes or changes Excel and Word files, slides, web pages and flashcards.
- **Code** edits a repository, runs commands you approve, and can open a pull request. It uses [Keel Code](https://github.com/olivermikkola/keel-code) when that is installed, and a simpler built-in engine otherwise.
- **Keelbot** does a job on a schedule, or when a folder changes, and leaves you the result.
- **Optional downloads** add pictures, voice in Finnish and English, and short videos.

You see each file change before it is saved, unless you turn on auto-apply.
Shell commands ask first. Web search also asks first, and it sends your search
words to a search service; [which ones, and what they do with them](docs/features.md).

More: [everything it can do](docs/features.md) · [what works and what does not yet](docs/roadmap-1.0.md) · [what has been tested](docs/everyday-readiness.md)

## Install

Grab the latest installer from [**GitHub Releases**](https://github.com/olivermikkola/keel-desktop/releases):

- **macOS:** `.dmg` (Apple Silicon `aarch64` or Intel `x86_64`) — drag **Keel Desktop** into Applications
- **Fedora / RHEL:** `.rpm` — `sudo dnf install ./Keel.Desktop-*.x86_64.rpm` (pulls in everything Keel's model engine needs, including `openssl3-libs` on Fedora 45+)
- **Ubuntu / Debian:** `.deb` — `sudo apt install ./Keel.Desktop_*_amd64.deb`
- **Other Linux:** `.AppImage` (needs FUSE 2: `fuse-libs` on Fedora, `libfuse2` on Ubuntu). If the model engine is missing a system library, Keel tells you which one and the command that installs it.
- **Windows:** `.exe` (NSIS setup) or `.msi`
- **In-app updates (`v0.7.1+`):** Once installed on macOS, Windows, or Linux AppImage, Keel checks for signed releases in the background (and under **Settings → App updates**) and lets you **Update & restart** right inside the app. From `v0.8.4`, `.deb` and `.rpm` installs do the same: Keel downloads the signed package, checks it, and asks for your computer's password to install it.
- **From a terminal:** `keel update` ([Keel Code](https://github.com/olivermikkola/keel-code)) updates Keel Desktop too, once this version has been opened. `keel-desktop --update` does only Desktop, and `--check` only looks.

### From source on Linux

Creates `~/.local/bin/keel-desktop`, `~/.local/bin/keel-desktop-cli`, and a desktop launcher entry so **Keel Desktop** appears in your application menu:

```sh
./scripts/install-linux.sh
```

## Develop & test

### Prerequisites

- Rust (stable, tested with `1.100`, plus `clippy` and `rustfmt`)
- Node.js (`20+`, for `ui/tests/*.test.mjs`)
- On Linux: `libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev`
- Local inference: Keel downloads and runs its own pinned `llama-server`. It does not pick up other copies on the computer; set a custom path in Settings to use one.

### Get the scan reader

```sh
./scripts/fetch-scan-reader.sh
```

This downloads two small models (10 MB, checked) that are built into the app. Without them Keel builds, but cannot read scans. `check.sh` does this by itself.

### Run checks

```sh
./scripts/check.sh
```

### Run the desktop app in dev mode

```sh
cargo run -p keel-desktop
```

### Headless CLI smoke test (no GUI window)

```sh
cargo run -p keel-core --bin keel-desktop-cli -- --help
```

`keel-desktop-cli` exposes model information and one-shot prompts through
Desktop's local engine. For a terminal coding session, use
[Keel Code](https://github.com/olivermikkola/keel-code).

## Repository layout

```text
crates/keel-core   Local agent loop, tools, SQL sandbox, model catalog/runtime, stdio MCP, sessions
src-tauri          Tauri 2 desktop shell, IPC commands, event streaming, brand icons
ui                 Zero-dependency dark-mode frontend + built-in live viewers
scripts            Local check and verification scripts
```

## The Keel family

| Product | What it is |
| --- | --- |
| **Keel Desktop** (this repo) | The everyday app for Mac, Windows and Linux |
| [Keel for iPhone and iPad](https://moesystems.com/keel/mobile/) | Runs the model on the phone. On the App Store |
| [Keel Web](https://moesystems.com/keel/web/) | Runs in your browser, nothing to install |
| [Keel Code](https://github.com/olivermikkola/keel-code) | Coding agent for the terminal |
| [Keel for Android](https://github.com/olivermikkola/keel-mobile-android) | Pre-alpha, build it from source |
| [Keel Arena](https://github.com/olivermikkola/keel-arena) | Benchmarks for local models and agents |

How they fit together: [product vision](https://github.com/olivermikkola/keel-code/blob/main/docs/VISION.md).

## License

MIT — see [LICENSE](LICENSE).

Voice is a separate download. It contains [Piper](https://github.com/OHF-Voice/piper1-gpl) (GPL-3.0, run as its own program, source in the same release), `parakeet-cli` from [whisper.cpp](https://github.com/ggml-org/whisper.cpp) (MIT), the speech model [Parakeet TDT 0.6B v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3) by NVIDIA ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/), [converted to GGML and quantized](https://huggingface.co/ggml-org/parakeet-GGUF)), and the [Piper voices](https://huggingface.co/rhasspy/piper-voices) Harri and Joe (recordings CC0).
