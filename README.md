# Keel Desktop

[![CI](https://github.com/olivermikkola/keel-desktop/actions/workflows/ci.yml/badge.svg)](https://github.com/olivermikkola/keel-desktop/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/olivermikkola/keel-desktop)](https://github.com/olivermikkola/keel-desktop/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**Your everyday AI assistant — running on your own computer.**
Chat, work through documents and data, build websites and slides, generate
images, and write code. The model runs locally on your machine; nothing has
to leave it. No account, no subscription, no cloud fallback.

Keel Desktop is the everyday app of the Keel family. Chat and Work use Desktop's
local model runtime. Code can use that runtime or the separate
Keel Code (`keel`) on supported setups. [Keel product vision](https://github.com/olivermikkola/keel-code/blob/main/docs/VISION.md)

Built with **Tauri 2**, **Rust**, and **llama.cpp** (`llama-server`), carrying the **Keel** small-model harness and workspace (Ink, Slate, and warm Paper light themes) from Keel Mobile onto the desktop without iOS memory or sandbox restrictions.

## Get started

1. Download the installer for your platform. For unreleased changes after the latest tag, build from `main` using the instructions below. [MoE Systems downloads](https://moesystems.com/keel-desktop/) · [GitHub releases](https://github.com/olivermikkola/keel-desktop/releases)
2. Open Keel and choose **Set up my AI**. Guided setup recommends a model for your RAM/VRAM and installs the runner and model. You can pause setup and resume it later, connect Ollama, LM Studio, or another OpenAI-compatible server, browse trending GGUFs in **Models → Discover**, drop a `.gguf` file directly onto the window, or click **Look in my Models folder**.
3. Ask a question in **Chat**, open a folder in **Work** (or click **Try with sample files** for a ready-to-use folder), or choose a Git repository in **Code**.

![Keel Desktop Work mode showing sample prompts and a budget document preview](https://moesystems.com/assets/keel-desktop-work.webp)

*Work mode with sample documents.*

## What you can do

### Everyday assistant — Chat & Work

- **Document chat:** Drag and drop files, paste images from the clipboard, or attach PDFs, DOCX, PowerPoint (`.pptx`, `.pptm`, `.ppsx`), Excel (`.xlsx`, `.xlsm`), text, Markdown, CSV, and code. Inspect the extracted source and ask follow-up questions. Large documents use labeled excerpts. In Chat, attached images are sent as pixels so a vision-capable model can describe what it sees.
- **Web search:** Chat and Work can look up current public facts with `web_search` after you approve the request. It works without a key or an account: the search text goes to [Exa](https://exa.ai/privacy-policy), then to [Tavily](https://www.tavily.com/privacy) and last to DuckDuckGo, each only if the one before does not answer. Exa and Tavily may use it to improve their services; Exa also trains its models on it. With your own Exa, Tavily or Brave key (optional, on Connectors) searches go to that company only. Answers still come from your local (or connected) model.
- **Scans and photos:** Keel reads the text on scanned PDF pages, faxes, photos of papers, and screenshots by itself, on your computer, with nothing to install. Crooked, sideways, and upside-down pages are fine. Search looks inside them too. It reads languages with Latin letters, not handwriting, and a letter or digit can be wrong (“5 l” may become “51”), so check important numbers. The reader is two small [PaddleOCR](https://github.com/PaddlePaddle/PaddleOCR) models (Apache 2.0).
- **Projects:** Reusable instructions, reference documents, an optional working folder, and conversations grouped around the same work.
- **Memory:** Editable local context for future conversations. Open it from the sidebar or Settings, or explicitly ask “Remember that …”; ordinary conversation is not automatically mined for memories.
- **Conversation tools:** Search message text and titles, tidy automatic titles, empty-chat reuse, rename, pin, export to Markdown, edit a prompt in a copy, retry a text answer, one-click **Continue** on interrupted replies, live context-window memory meter (`>= 75%` compaction highlight), drafts, undo deletion, and keyboard shortcuts (`Ctrl/Cmd+N/K/B/,/1/2/3`, `Esc` to stop). Interrupted replies keep partial answers and proposed edits.
- **Library:** Find approved documents, websites, code, generated PNGs, short videos (`.mp4`), and Photo Slides across your workspaces.
- **Readable replies & themes:** Smooth incremental streaming with live thinking timer, tables, numbered steps, quotes, task lists, web links, and code blocks with copy controls. Direct answers are the default; reasoning is optional and persisted. Choose **Ink**, **Slate**, or warm **Paper** light theme in Settings.
- **Three modes, one model:** Chat answers without workspace tools. Work handles files, documents, and data with staged edits. Code adds repository tools, approved shell commands, and diff review. Existing threads keep their history and map into the appropriate mode.
- **Keelbot:** Give Keelbot a job and a time, such as "every weekday at 08:05, read the new files in this folder and tell me what needs an answer". It can also run once, on chosen weekdays, or when something in its folder changes. It runs with the AI on this computer and leaves the result on the Keelbot page. If a run fails, Keelbot tries again by itself. A job gets one folder, the web without asking, or read-only Gmail and GitHub, and never mixes these. File changes still wait for your approval. No phone is needed.
- **Keep Keel running:** Settings → **Keep Keel running** starts Keel at login and keeps schedules, the paired phone host, and a running reply alive after the window closes. Reopen from the tray icon; **Quit Keel** in the tray stops the process and frees the GPU. A reply that finishes while the window is hidden raises a desktop notification.

### Built-in apps & live viewers

- **Websites** — live sandboxed HTML/CSS/JS preview with Print/PDF and standalone **Export HTML**
- **Sheets** — `run_sql` with CSV files and Excel (`.xlsx`) sheets auto-mounted as typed SQLite tables (`INTEGER`/`REAL`/`TEXT`) plus a read-only `files` table, row/column counts, quick table filtering, and a preview of every sheet in a workbook. Keel can make new workbooks and change cells in existing ones without touching their formatting or other sheets
- **Docs** — Word (`.docx`) creation, editing, and preview plus Markdown viewer
- **Study** — interactive `Q:`/`A:` flashcards and multiple-choice quizzes with live score tracking and reset
- **Slides** — HTML presentation preview with slide navigation, Print/PDF export, and standalone **Export HTML**
- **Arena compare** — open a local [Keel Arena](https://github.com/olivermikkola/keel-arena) results JSON and view the offline compare / dashboard HTML from **Models → Compare test runs** (requires `python3 -m keel_arena` on PATH; see [docs/arena-compare.md](docs/arena-compare.md))

### Build software — Code

- **Small-model tuned Rust harness (`keel-core`):** streaming SSE responses with reasoning separation and text-format tool-call fallback parsing; repeat-tool guard, active failure circuit breaker, and tool-schema-aware context-window compaction; workspace tools confined safely to the selected folder (`list_files`, `read_file`, `search_files`, `propose_edit`, `create_file`, `delete_file`, `rename_file`, `run_sql`, `run_shell`).
- **Staged diff review & approvals:** Review proposed edits file-by-file in the interactive Diff viewer (approve or reject individually or all at once, or toggle auto-apply for workspace edits), while shell commands and mutating MCP calls prompt for `Allow once`, `Allow for this chat`, or `Deny`.
- **Local `stdio` MCP servers:** Configure standard MCP servers globally in Keel's OS config directory (`mcp.json`) or per-workspace in `.keel/mcp.json`. Workspace MCP servers are gated behind an explicit folder-trust toggle in **Connectors** so untrusted repos cannot auto-spawn commands.
- **Isolated checkout** runs edits and tests in a separate Git worktree based on the selected repository's HEAD. In Code, choose **Start isolated checkout**, run a test, review the patch, and choose **Apply patch to repo** when it is ready. You can undo the applied patch from the same panel.
- **Guided GitHub publishing** can commit reviewed changes on a feature branch, push the branch, and open a pull request. A failing recorded test blocks publishing. Opening a PR requires a GitHub remote and an authenticated GitHub CLI (`gh`).
- **Keel Code (CLI) in Code** drives `keel --acp` (JSON-RPC over stdio): thoughts, tool calls and diffs stream live as `session/update`, each `session/request_permission` becomes an approval card, and **Stop** sends `session/cancel`, which ends the model's answer at once. Diffs land in Diff as staged edits, and the thread's journal stays resumable from a terminal. **Code tools** (Settings → Code, or click the Engine pill in Code) picks the CLI's tool set: Minimal, Standard or Full (`keel --profile`). A `keel` from before ACP still works through `keel run --json`, without the tool set choice. Choose **Keel Code (CLI)** under Settings → Code and use **Find Keel Code…** to keep a private copy of the `keel` binary, so a different `keel` early on PATH cannot shadow it. Finish the current turn before resuming a journal in the terminal. Code shows the available command boundary: on macOS agent commands stay off until a confined Keel CLI is present, and Windows runs commands with approvals only because there is no OS sandbox equivalent to Landlock or Seatbelt. If `keel` is installed when Keel Desktop starts and you have not chosen an engine, Code uses `keel`. Without it, Code uses the built-in engine.

### Models & images

- **Local models & `llama-server` lifecycle:** Curated GGUF catalog (`Bonsai 2.5` 27B, `Bonsai 2` 4B/9B, `LFM3` 1.7B, `MiniCPM5` 2B, `Inkling 2 Mini`) with RAM/VRAM fit indicators, storage usage bar, configurable context window (`Auto` / `4K` / `8K` / `16K` / `32K` / `64K` / `128K`), and a pinned revision + SHA-256 verification for every model in the catalog.
- **Easy model discovery & bring-your-own `.gguf`:** Browse trending or searched Hugging Face GGUF repos right inside **Models → Discover** (with automatic best-quantization selection and hardware fit filtering), drag and drop `.gguf` files anywhere onto the Keel window, click **Look in my Models folder**, paste a Hugging Face repo URL or `owner/repo` string, or connect any OpenAI-compatible local or remote server (`http://127.0.0.1:8080/v1`, Ollama, LM Studio). Guided setup notices your RAM and graphics chip before recommending a model. Settings can choose Automatic, Graphics chip, or Processor; that choice reaches the runner, and a later message reuses the process when the model, context, and choice are unchanged. **Check this model** runs three short questions; a model that fails is not offered as the one for this computer (it stays installed and can still be started by hand). The status line shows answer speed, duration, and live context-window usage.
- **Optional Images:** One button downloads a picture engine and a model (about 4.9 GB) and draws on your computer. Or connect a local AUTOMATIC1111 / Forge server, or your own `stable-diffusion.cpp` program (`sd-cli`). Generate PNGs into your workspace, and use them in website/slide previews. Job history, failure states, and stop-waiting controls are included.
- **Optional Voice:** Speak a message and hear the answer, in Finnish and English. **Settings → Voice → Set up Voice** downloads everything (about 0.8 GB), and it runs on your computer.
- **Optional Short Videos:** Make a short video from your own pictures and clips. Needs FFmpeg: one button gets it on Windows and Mac, and on Linux you install it yourself.

See [the road to 1.0](docs/roadmap-1.0.md) for what works, what does not, and what comes next, and [everyday assistant validation](docs/everyday-readiness.md) for tested flows and real-model limitations.

## Optional image setup

1. Start your local AUTOMATIC1111 or Forge server with its `--api` flag and PNG output. Its models stay on that server.
2. Open **Apps → Make Pictures**, enter the loopback URL (usually `http://127.0.0.1:7860`), and click **Connect**.
3. Choose a checkpoint and output folder, write a prompt, and generate. PNGs save to `assets/keel-<id>.png`.
4. Open **Work → Websites** or **Slides** using the same folder and ask Keel to use the generated asset path.

No image model or server is needed for Chat, Work, or Code. **Stop waiting** cancels Keel's request; the image server may still finish computing. Hosted inference is not configured for this adapter.

See [the AI hub architecture and roadmap](docs/ai-hub.md) for current behavior and optional packs.

## Install

### Download prebuilt desktop installers (macOS, Linux, Windows)

Grab the latest installer from [**GitHub Releases**](https://github.com/olivermikkola/keel-desktop/releases):

- **macOS:** `.dmg` (Apple Silicon `aarch64` or Intel `x86_64`) — drag **Keel Desktop** into Applications
- **Fedora / RHEL:** `.rpm` — `sudo dnf install ./Keel.Desktop-*.x86_64.rpm` (pulls in everything Keel's model engine needs, including `openssl3-libs` on Fedora 45+)
- **Ubuntu / Debian:** `.deb` — `sudo apt install ./Keel.Desktop_*_amd64.deb`
- **Other Linux:** `.AppImage` (needs FUSE 2: `fuse-libs` on Fedora, `libfuse2` on Ubuntu). If the model engine is missing a system library, Keel tells you which one and the command that installs it.
- **Windows:** `.exe` (NSIS setup) or `.msi`
- **In-app updates (`v0.7.1+`):** Once installed on macOS, Windows, or Linux AppImage, Keel checks for signed releases in the background (and under **Settings → App updates**) and lets you **Update & restart** right inside the app. From `v0.8.4`, `.deb` and `.rpm` installs do the same: Keel downloads the signed package, checks it, and asks for your computer's password to install it.

### Install locally on Linux (from source)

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

One engine, focused surfaces — the canonical positioning is the
[Keel product vision](https://github.com/olivermikkola/keel-code/blob/main/docs/VISION.md).

| Product | What it is |
| --- | --- |
| [Keel Code](https://github.com/olivermikkola/keel-code) | CLI + TUI coding agent (`keel`) for small local models — Code mode's canonical engine |
| **Keel Desktop** (this repo) | Everyday local-AI app: Chat, Work, Images, Code, Arena compare |
| [Keel Mobile](https://moesystems.com/keel/mobile/) | Standalone on-device iPhone agent — the model runs on the phone |
| [Keel Mobile for Android](https://github.com/olivermikkola/keel-mobile-android) | On-device Android agent, source-build pre-alpha |
| [Keel Web](https://moesystems.com/keel/web/) | Browser-local WebGPU AI agent — runs in your browser with no install |
| [Keel Console](https://github.com/olivermikkola/keel-xbox) | Living-room app for Xbox / TV |
| [Keel Arena](https://github.com/olivermikkola/keel-arena) | Public benchmarks and scorecards — the proof layer |

## License

MIT — see [LICENSE](LICENSE).

Voice is a separate download. It contains [Piper](https://github.com/OHF-Voice/piper1-gpl) (GPL-3.0, run as its own program, source in the same release), `parakeet-cli` from [whisper.cpp](https://github.com/ggml-org/whisper.cpp) (MIT), the speech model [Parakeet TDT 0.6B v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3) by NVIDIA ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/), [converted to GGML and quantized](https://huggingface.co/ggml-org/parakeet-GGUF)), and the [Piper voices](https://huggingface.co/rhasspy/piper-voices) Harri and Joe (recordings CC0).
