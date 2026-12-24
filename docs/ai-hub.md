# Keel as a local AI hub

Keel has three ways to work with the same assistant and model library:

- **Chat**: questions, explanations, brainstorming, and writing. No workspace tools, MCP tools, or external coding harness. Works without a folder.
- **Work**: tasks over a selected folder, including documents, CSV analysis, websites, slides, and study material. Inspect files, stage changes, review, then preview the result. No built-in shell tool.
- **Code**: repository exploration, changes, commands, tests, and diff review. The built-in harness requests approval for shell commands. Installed external CLI harnesses can be selected in Code and use their own execution/approval policy.

A thread keeps its mode through its persisted `app_preset`. Existing `general` threads open in Work; Websites, Docs, Sheets, Study, and Slides remain specialized Work threads. Switching modes resumes a recent matching thread or creates one. Creating a new thread in a mode uses that mode. Navigation is held during a text generation so its events cannot appear in another thread.

## Optional capabilities

The Tools library shows what works today and what is planned. Text models are shared by all three modes. Download only a text model you need, import an existing GGUF, or explicitly connect an existing OpenAI-compatible model server. Media tools do not require a local text model.

**Set up pictures** in Make Pictures downloads everything Images needs, about 4.9 GB, into Keel's data directory: a fixed version of `stable-diffusion.cpp` (MIT) and FLUX.2 klein 4B with its text encoder and decoder (all Apache 2.0). Every file has a pinned address and checksum. The program is downloaded and started first, so a computer that cannot run it finds out before the large files. A cancelled download continues later, and **Remove** deletes it all. A user who does not use Images downloads nothing.

| Computer | Works with |
| --- | --- |
| Linux (x86-64) | Ubuntu 24.04, Fedora 39 or newer; Vulkan, or the processor |
| Windows (x86-64) | Vulkan, or the processor |
| Mac | Apple silicon with macOS 26 or newer |

A picture needs about 6 GB of free memory. When there is less, Keel first stops its own idle chat model; it starts again with the next message, after the picture if both do not fit. If Keel is answering at that moment, it asks you to wait. On a Radeon 890M, a 1024 × 1024 picture took 24 seconds. On the processor alone, 512 × 512 took a minute and a half and 1024 × 1024 almost five minutes. Descriptions can be in Finnish. Words inside a picture are often misspelled.

Under **Picture engine**, Images can instead use a loopback AUTOMATIC1111 / Forge API server, or your own `sd-cli` program with a model file. Keel does not install those. An existing local server can be reused without duplicating its models in Keel.

The server adapter uses `GET /sdapi/v1/sd-models` for checkpoint discovery and `POST /sdapi/v1/txt2img` for one PNG. Endpoint configuration is explicit and restricted to HTTP loopback. Redirects are disabled. This adapter does not configure hosted inference or send prompts to a cloud fallback.

Image jobs have running, succeeded, failed, and cancelled states. Their request, chosen checkpoint, output folder, and artifact path are kept in Keel's data directory. An app restart marks interrupted jobs failed and never replays them. Only one request is active at a time; With a server, **Stop waiting** cancels Keel's request, not the server's global queue. The server may still finish its computation. The UI labels this explicitly. Keel's own engine and `sd-cli` are stopped at once.

Successful images are written as new `assets/keel-<job-id>.png` files in the selected workspace. Clicking Generate authorizes creation of this new artifact; existing workspace files are not overwritten. In Work, refer to that relative path when building a website or deck. Both the sandboxed preview and standalone **Export HTML** embed local PNG references as data URLs so exported pages stay self-contained.

## 0.5.0 upgrades

1. **Web search in Chat & Work:** `web_search` is an explicit tool (also available in Code). It requires the same user approval path as shell/MCP. The search text leaves the machine: to Exa by default (free, no key), then to Tavily and last to DuckDuckGo, each only if the one before does not answer. With a saved Exa, Tavily or Brave key it goes to that company only. The approval names the companies; there is no silent cloud chat fallback.
2. **Vision in Chat:** image attachments keep their pixels (`image_data_url`) and Chat sends OpenAI-compatible multimodal `image_url` parts to the local or connected model. OCR remains an optional caption/fallback when Tesseract is installed or when a text-only model rejects images.
3. **Keep the model loaded:** the graphics-or-processor choice from Settings reaches the runner, and a later message reuses that process when the model, context, and that choice are unchanged.
4. **Check this model:** Settings can run three short questions (a saved preference, a number in a note, and a question the note does not answer). A model that fails is not offered as the one for this computer; it stays installed and can still be started by hand.

## 0.6–0.7 shipped

1. **One coding engine:** Code mode's canonical engine is the Keel CLI (streaming events, GUI approvals, shared JSONL journals), and 0.7.3 adopts it automatically once a real `keel` is installed. The built-in `keel-core` harness remains the default for installs without the CLI. Chat, Work, and Images stay Desktop-owned.
2. **Model packs & scheduling:** VRAM-aware detection, verified capability packs, and unload/scheduling on top of keep-alive exist; the curated Lightweight / Balanced / Powerful labels still need measured hardware rows before they are presented as advice.
3. **Reliability evidence:** the held-out suite runs end to end and publishes measured Linux CPU and Vulkan GPU rows. Apple Metal is still unmeasured and the 27B rows are TBD; native mid-turn recovery is a documented case with no fixture yet.
4. **Hub expansion:** audio STT/TTS packs, an image adapter, and a local video studio ship as optional tools. Explicit remote text providers with a stored key exist; there is still no silent cloud fallback.
5. **Phone and schedules:** the local HTTPS host pairs Keel Mobile by QR code, wakes the model for a phone message, and starts new work from the phone. Keelbot jobs run at clock times, or when something in their folder changes, while Keel Desktop is open, with or without a paired phone (or through `keel-desktop-cli host` on a headless machine).

## Next milestones

The order of work towards 1.0 is in [the 1.0 roadmap](roadmap-1.0.md).

1. **Reliable everyday use:** attachments, projects, saved preferences, Library, durable replies, guided setup, web search, vision, Home attention state, and schedules are implemented. Next: broader real-model evaluations (Apple Metal row, 27B row, a mid-turn recovery fixture), packaging the Keel CLI with the app instead of requiring a PATH install, and lower CPU latency.
2. **Model packs:** adapters, manifests, resumable downloads, a persistent background download queue (enqueue multiple models, pause/resume, prioritize, and cancel), removal, VRAM scheduling, and per-tier memory guidance exist. Interrupted or queued downloads are remembered and pick up where they stopped on the next launch.
3. **Voice in the product:** Settings → Voice downloads pinned speech programs and models with one button (Parakeet listens, Piper reads aloud, in Finnish and English). The composer mic and read-aloud use them; when Voice is not set up they use the programs the user registered under **Use your own voice programs**.
4. **Video:** short-video rendering runs locally through FFmpeg when it is installed. The studio checks for the tool when it opens, shows the platform install command, and keeps rendering disabled until FFmpeg is detected; it does not install the runtime itself.
5. **Explicit remote providers:** opt-in endpoint/auth configuration with a stored key, clear location labels, an explicit cost line (billed by the provider on your own key — Keel does not see or track spending), and a timed **Test connection** that reports what the server offers are in place.

System RAM and GPU/VRAM detection inform model sizing and pack scheduling; keep-alive holds the chosen model between messages, using the graphics-or-processor choice from Settings. An image server, if you choose one, stays user-managed.

Short Videos needs FFmpeg. Keel uses the one on the computer when there is one. Otherwise **Set up short videos** downloads FFmpeg 9.1 (GPL 3, with a pinned address and checksum): on a Mac with macOS 12 or newer 27 to 33 MB from [Martin Riedl's builds](https://ffmpeg.martin-riedl.de), on Windows 114 MB from [Gyan's builds](https://www.gyan.dev/ffmpeg/builds/). Keel runs it as a separate program and does not contain it. On Linux it has to be installed with the system's own tools, because no checked build may be passed on yet.

## Verification

`./scripts/check.sh` checks formatting, workspace Clippy, Rust tests, UI unit tests, `scripts/test_publish_eval_targets.py` (fail-closed TBD scaffold), and `scripts/verify_v06_taggable.sh` (version/workflow gate). Full GitHub CI also runs browser smoke (`scripts/ui-smoke.py`) and a Linux native `--ui-smoke-test` path. Rust integration tests use local HTTP fixtures to verify the actual text-tool loop and image API adapter without downloading models or contacting live systems. They cover Chat tool rejection, Work staging/approval, image saving, malformed responses, cancellation, and restart recovery.

For repeatable frontend checks, install Playwright (`pip install playwright==1.56.0` and `python -m playwright install chromium`) and run `python scripts/ui-smoke.py`. It serves the real frontend with a test-only mock of Tauri IPC, checks the mode and image flows, and writes screenshots to a temporary folder (or `KEEL_SMOKE_OUTPUT`). This verifies frontend behavior, not native file dialogs, GPU inference quality, or a production image-server installation.
