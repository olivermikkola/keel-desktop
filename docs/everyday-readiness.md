# Everyday assistant

The target is an assistant a person can use for recurring writing, document, data, and coding work without managing model-server commands. 0.4.0 made those workflows concrete; 0.5.0 added approved web search, Chat vision, keep-alive, and a model check; 0.6.0 added Keel CLI Code mode, VRAM/pack scheduling, held-out eval scaffolding, local STT/TTS packs, and explicit opt-in remote providers. 0.7.x adds easy GGUF discovery, signed in-app updates, a phone-pairing host with a 24/7 scheduler, a video studio, and the Home surface for runs that need attention. 0.8.x adds Keelbot jobs, reading and changing Excel files, free web search, and updates inside the app for `.deb` and `.rpm` installs. It does not establish parity with Claude Pro, or justify a blanket recommendation to cancel a subscription.

## Ready for testing

- Guided local setup: a recommendation based on total RAM, a pinned/checksummed model-runner package, model download/verification, RAM-aware configurable context window, and managed startup. An existing compatible server can be connected instead. The bundled packages cover macOS Intel/Apple Silicon, Windows CPU x64/ARM64, and Linux x64/ARM64; runtime compatibility and performance still depend on the user's hardware and operating system.
- Keep-alive & model check: the graphics-or-processor choice reaches the runner, and a later message reuses that process when the model, context, and that choice are unchanged. Settings **Check this model** runs three short questions; a model that fails is not offered as the one for this computer (it stays installed and can still be started by hand). The status line shows how long the last answer took.
- Chat with attachments: drag-and-drop, clipboard image paste, or file picker import for pure-Rust PDF/DOCX, PowerPoint (`.pptx`, `.pptm`, `.ppsx`), Excel (`.xlsx`, `.xlsm`), text/CSV/code import, text from scanned PDF pages, photos and screenshots with a built-in reader (Latin letters, no handwriting), source inspection, and source context retained for follow-up questions. Files are limited to 20 MB and extracted text to 300,000 characters. In Chat, image attachments also send image pixels as multimodal `image_url` parts when the model accepts them; the text read from them is a caption/fallback. The model receives bounded excerpts when full source text will not fit; the prompt labels those excerpts explicitly.
- Web search: Chat and Work (and Code) can call `web_search` after explicit user approval. It works without a key through Exa (then Tavily, then DuckDuckGo, if one does not answer), or through Exa, Tavily or Brave with your own key; Keel does not fall back to a cloud chat model.
- Projects: instructions, reusable reference documents, optional working folders, and related conversations. Project documents are not added to unrelated conversations.
- User-controlled preferences: explicit “Remember that …” requests or edits in Memory (sidebar or Settings). These are included in future model context and can be edited or cleared locally. This does not guarantee every model will obey them.
- Conversation management: content/title search, rename, pin, export Markdown, fork-before-edit, retry text-only answers, draft retention, and delete/undo. Deleted conversations move to the app's local trash directory; undo restores them. They are not securely erased by deletion.
- Library: approved workspace files, generated PNGs, short videos (`.mp4`), and Photo Slides, linked back into Work. Files remain in their original folders.
- Recovery: a durable assistant draft records partial output and staged edits. Cancellation, server errors, and app restarts retain that state. File review waits until generation ends, preventing concurrent snapshot writes from losing an approval. Shell/MCP approvals are installed before the UI is notified and grants apply to the current thread/folder.
- Streaming: UTF-8 survives arbitrary byte boundaries; split reasoning and tool tags do not leak into the visible reply. Oversized tool output is explicitly shortened to fit context. Older conversation turns can be compacted; oversized current requests fail with a useful explanation instead of silently truncating the user's request.
- Home: shows the turn that is running, what it needs (review, stop, retry), and recent conversations with pending files or a stopped reply. Opening Home during a turn does not switch the underlying conversation.
- Phone and schedules: a local HTTPS host with pinned TLS pairs Keel Mobile by QR code; a phone message or a due schedule wakes the same local model a desktop message would. Every phone has its own key and can be removed on its own. A phone can run or allow commands only after that was turned on for it at the computer, and each command still asks; phones paired with the older shared code never can. Schedules (Keelbot jobs) run while Keel Desktop is open, with or without a paired phone, or through `keel-desktop-cli host` on a headless machine. Interrupted runs are marked on the next start rather than replayed. A planned run that failed is tried again after 5, 15, and 30 minutes, unless a job with a folder had already used a tool. Due jobs run one at a time, and the computer does not fall asleep by itself while one works.

## Verification available in the repository

- `cargo test -p keel-core`: unit and HTTP integration coverage, including file confinement, actual tool dispatch, staging/apply, PDF/DOCX/text extraction, source scope, explicit memory, UTF-8/tag fragmentation, interruption recovery, checked download resume, checksum failures, and archive path traversal.
- `node --test ui/tests/*.test.mjs`: state and Markdown rendering checks, including tables, code copying markup, and executable-link rejection.
- Linux CI also starts a real Tauri window under Xvfb with `--ui-smoke-test`, using a temporary app data directory. The actual frontend must bootstrap through native IPC, create its initial Chat session, and render its composer. This complements the fixture-based flow checks; it does not operate native file dialogs.
- `python scripts/ui-smoke.py`: real frontend with a test-only Tauri IPC fixture. Exercises guided setup, attachments/source preview, preferences, projects, thread rename/pin/search, Chat/Work/Code, file review, Library, Images, and sandboxed asset previews. Native pickers and GPU inference are not simulated as real interactions by this test.
- `KEEL_EVAL_MODEL_PATH=/path/model.gguf cargo run -p keel-core --example check_managed_setup`: an opt-in real download/start/stop check. It downloads and verifies the pinned runner, loads a supplied GGUF, checks its model alias, and stops it. Passed locally on Linux with Bonsai 4B and runner b12428.
- `KEEL_EVAL_URL=http://127.0.0.1:19181/v1 KEEL_EVAL_MODEL=model-name cargo run -p keel-core --example evaluate_local`: opt-in task checks using the actual agent engine and a running model. Case definitions and graders live in `keel_core::eval_cases`. Packs: `smoke` (five everyday cases) and `held_out` (smoke plus preference-conflict, CSV filter, multi-file code, buried-fact recall, unknown-from-brief, long-session compaction, and native mid-turn recovery). `KEEL_EVAL_CASE` restricts a run to one case; `KEEL_EVAL_PACK` selects a pack (default `smoke`); `KEEL_EVAL_RUNS` repeats each case and reports success rate plus p50 latency (default `1`). It creates disposable CSV/code fixtures; code checks apply staged edits in that fixture and check results with Python. `native_recovery_mid_turn` goes through the app's real recovery path: a reply streams into the durable draft, Keel "closes" mid-reply, the next start runs the same recovery as a real launch, and the model is asked to carry on; it passes only if it finishes the list and the total without starting over. Review answers as well as heuristic pass flags.

## Published targets

Formal targets for recommended model × hardware combinations. Fill a cell only after a measured run on that model × hardware with the held-out pack (`KEEL_EVAL_PACK=held_out`) and enough repeats (`KEEL_EVAL_RUNS`, typically ≥5). Columns:

| Column | Meaning |
| --- | --- |
| TTFT | Time to first visible answer token (`ContentDelta`); pack median as `pack_p50_ttft_seconds` in the JSON report |
| p50 latency | Pack median of per-case `p50_seconds` (`pack_p50_seconds` in the JSON report) |
| Success rate | Pack-level fraction of passed case samples (`pack_success_rate`) |
| Peak RSS | Peak resident set size of the model server (pass `KEEL_EVAL_PEAK_RSS_MB` when known; else measure with OS tools) |

Measured rows below come from 5-run `held_out` evaluations of the 11-case pack, before `native_recovery_mid_turn` was added (2026-12-06), on Linux x86_64 CPU and Vulkan integrated GPU (`docs/eval-results/2026-11-24-*.json`, applied via `scripts/publish_eval_targets.py`). Unmeasured rows (`Bonsai 2.5 · 27B`) stay `TBD`. **Apple Metal is unmeasured** — do not infer Metal numbers from Linux runs.

| Model | Hardware | TTFT | p50 latency | Success rate | Peak RSS |
| --- | --- | --- | --- | --- | --- |
| LFM3 · 1.7B | CPU | 0.94s | 1.60s | 98% | 484 MiB |
| LFM3 · 1.7B | GPU | 0.90s | 1.28s | 91% | 384 MiB |
| MiniCPM5 · 2B | CPU | 0.39s | 1.14s | 95% | 745 MiB |
| MiniCPM5 · 2B | GPU | 0.33s | 0.90s | 93% | 409 MiB |
| Bonsai 2 · 4B | CPU | 1.66s | 2.42s | 82% | 2.1 GiB |
| Bonsai 2 · 4B | GPU | 0.99s | 1.45s | 80% | 1.6 GiB |
| Bonsai 2 · 9B | CPU | 2.68s | 4.11s | 98% | 2.3 GiB |
| Bonsai 2 · 9B | GPU | 1.68s | 2.29s | 96% | 1.9 GiB |
| Bonsai 2.5 · 27B | CPU | TBD | TBD | TBD | TBD |
| Bonsai 2.5 · 27B | GPU | TBD | TBD | TBD | TBD |

## Continuous evidence

Re-run against a deliberately started local OpenAI-compatible server. **Measure CPU and GPU/Metal as separate runs** — never copy CPU cells into the GPU row.

CI keeps the publish path honest without inventing cells: the main `CI` workflow runs `scripts/test_publish_eval_targets.py`, and the dispatchable **Eval targets evidence** workflow (`.github/workflows/eval-targets-evidence.yml`) re-runs that suite plus `--scaffold`. Optionally pass a human-supplied `docs/eval-results/*.json` for `--dry-run` validation and artifact upload — never auto-fills the Published targets table.

### Metal and 27B measurements

Two gaps need a specific machine, so they are one-command runs rather than CI gates:

- **Apple Metal:** run the **Measure Apple Metal held-out targets** workflow from the Actions tab (`workflow_dispatch`). It downloads the pinned LFM3 1.7B GGUF, verifies its SHA-256, runs `held_out` × the requested repeats on a macOS ARM runner, and uploads the report JSON. It never edits the table below; apply a reviewed row with `publish_eval_targets.py`.
  - A run on the shared `macos-latest` runner (1 repeat, 2026-12-05) completed with 90.9% success and p50 18.5 s, but the server log shows `n_threads = 3` and Flash Attention disabled — about 4.4 generated tokens/s. That is a 3-vCPU VM, not a representative Mac; treat the workflow as a repeatable smoke path and measure Metal on real hardware before publishing a row.
- **Local GGUF (the 27B rows):** `scripts/measure_held_out.sh <model.gguf> <alias> cpu 5 docs/eval-results/<date>-<alias>-cpu.json` starts the installed `llama-server`, waits for health, runs the pack, and stops it. Download the 27B Q2_0 model first (7.2 GB) — it is not kept on disk by default.
  - Measured on this laptop (15 GB RAM, CPU only, 2026-12-05): the 7.2 GB model loads, but time-to-first-token was 92.7 s and the two-sentence email case hit the 240 s per-case timeout. A full 5-run pack would take many hours and still not describe a usable experience, so the 27B CPU row stays `TBD`: this tier is loadable, not recommended.

### Scaffold (no invented metrics)

```bash
# Prints the Published targets table; fails if any metric cell is not TBD
python3 scripts/publish_eval_targets.py --scaffold
# Equivalent:
python3 scripts/publish_eval_targets.py --dry-run
```

### Smoke (dev check, not for Published targets)

```bash
KEEL_EVAL_URL=http://127.0.0.1:19181/v1 KEEL_EVAL_MODEL=bonsai4b \
  cargo run -p keel-core --example evaluate_local
```

### Hardware measurement — CPU

Start the model server on **CPU** (no GPU offload / Metal). Then:

```bash
# Optional: capture peak RSS of the llama-server process while the pack runs
#   Linux:   PEAK=$(ps -o rss= -p <pid> | awk '{printf "%.1f", $1/1024}')
#   macOS:   PEAK=$(ps -o rss= -p <pid> | awk '{printf "%.1f", $1/1024}')
#   Windows: use Task Manager / Get-Process WorkingSet64 (MiB)

# Omit KEEL_EVAL_PEAK_RSS_MB unless PEAK is set to a measured MiB number.
KEEL_EVAL_URL=http://127.0.0.1:19181/v1 KEEL_EVAL_MODEL=bonsai4b \
  KEEL_EVAL_PACK=held_out KEEL_EVAL_RUNS=5 \
  KEEL_EVAL_HARDWARE=cpu \
  ${PEAK:+KEEL_EVAL_PEAK_RSS_MB="$PEAK"} \
  KEEL_EVAL_OUT=docs/eval-results/$(date -u +%Y-%m-%d)-bonsai4b-cpu.json \
  cargo run -p keel-core --example evaluate_local

python3 scripts/publish_eval_targets.py \
  --report docs/eval-results/$(date -u +%Y-%m-%d)-bonsai4b-cpu.json \
  --model "Bonsai 2 · 4B" --hardware cpu --dry-run
# Drop --dry-run only after reviewing the would-be row.
```

### Hardware measurement — GPU / Metal

Start the **same** model on **GPU** (CUDA/Vulkan/ROCm) or **Apple Metal**. Use a separate JSON path and `--hardware gpu` or `--hardware metal` (both fill the GPU table row). Do not reuse a CPU report.

```bash
KEEL_EVAL_URL=http://127.0.0.1:19181/v1 KEEL_EVAL_MODEL=bonsai4b \
  KEEL_EVAL_PACK=held_out KEEL_EVAL_RUNS=5 \
  KEEL_EVAL_HARDWARE=metal \
  ${PEAK:+KEEL_EVAL_PEAK_RSS_MB="$PEAK"} \
  KEEL_EVAL_OUT=docs/eval-results/$(date -u +%Y-%m-%d)-bonsai4b-metal.json \
  cargo run -p keel-core --example evaluate_local

python3 scripts/publish_eval_targets.py \
  --report docs/eval-results/$(date -u +%Y-%m-%d)-bonsai4b-metal.json \
  --model "Bonsai 2 · 4B" --hardware metal --dry-run
```

On Linux/Windows with discrete GPU, set `KEEL_EVAL_HARDWARE=gpu` and name the file `…-gpu.json` instead of `…-metal.json`.

Stdout (and `KEEL_EVAL_OUT` when set) is pretty-printed JSON. Shape only — **the numbers below are placeholders, not measurements**:

```json
{
  "model": "bonsai4b",
  "pack": "held_out",
  "runs": 5,
  "case_filter": null,
  "hardware": "cpu",
  "pack_success_rate": null,
  "pack_p50_seconds": null,
  "pack_p50_ttft_seconds": null,
  "peak_rss_mb": null,
  "cases": [],
  "note": "Replace nulls with values from evaluate_local; never hand-edit Published targets."
}
```

Where results should land:

1. **Machine-readable:** keep the JSON under `docs/eval-results/<date>-<model>-<cpu|gpu|metal>.json` (or locally). Do not commit secrets or host-private paths.
2. **Human summary:** fill Published targets only via measured reports — scaffold first, then dry-run, then apply:

```bash
python3 scripts/publish_eval_targets.py --scaffold
python3 scripts/publish_eval_targets.py \
  --report docs/eval-results/YYYY-MM-DD-bonsai4b-cpu.json \
  --model "Bonsai 2 · 4B" --hardware cpu --dry-run
```

The script requires at least five complete held-out runs with per-case samples. The report model and hardware must match the requested row. The script checks the success rate and pooled p50 values against the samples. Use `--hardware metal` for a Metal report. Leave unmeasured cells TBD.
3. **Informal samples:** one-off development runs may stay under Observed real-model results below; they do not count as published targets.

No-model CI gates (no live server, no invented latency):

- Registry / graders: `cargo test -p keel-core --lib eval`
- Publish script fail-closed + TBD scaffold: `python3 scripts/test_publish_eval_targets.py`
- Taggable version gate: `./scripts/verify_v06_taggable.sh` (also via `./scripts/check.sh` and CI Format)
- Fail-closed regression for that gate: `python3 scripts/test_verify_v06_taggable.py`
- Full CI additionally runs `scripts/ui-smoke.py` (browser) and Linux native `--ui-smoke-test` (not part of `check.sh`)

Real-model runs stay opt-in (no CI GPU requirement); do not invent TTFT/p50 cells in Published targets.

## Observed real-model results

These are separate from the Published targets table above. Single CPU runs during development (Bonsai 4B Q2_0, 8K context, llama.cpp b12428; these are task samples, not representative benchmarks):

| Task | Result | Approximate elapsed time |
| --- | --- | --- |
| Two-sentence scheduling email | Passed content check | 15 seconds |
| Budget/date from an attached brief, with filename | Passed | 15 seconds |
| Sum CSV revenue through actual SQL tool calls | Passed | 73 seconds after narrowing the read-only tool profile; earlier run 95 seconds |
| Read Python source, stage an addition fix, apply and test | Passed | 113 seconds; no tool errors in the corrected run |
| Respect a saved vegetarian preference | Failed on the tested 4B prompt variants | 13–15 seconds |
| Same saved-preference check, Bonsai 9B Q2_0 | Passed | 39 seconds |
| Carry on after Keel closed mid-reply (`native_recovery_mid_turn`), Bonsai 2 9B Q2_0, Vulkan iGPU, 2026-12-06 | 5/5 passed (continued with West and the total); with the recovered draft removed as a control, 0/3 (restarted the list) | about 1 second each |

The saved-preference failure is material: persisting and supplying memory correctly does not make a small model follow it reliably. The larger recommendation passed this sample; it has not been proven reliable across a broad memory suite. CPU latency is also a limitation. Except for the last row, these samples ran on the CPU only. The Published targets table has rows for a Vulkan GPU, and Apple Metal is unmeasured.

One additional email experiment showed why the reasoning switch needed a backend fix: a 256-token response used approximately 40 seconds reasoning without producing the requested email. Passing `enable_thinking: false` to the chat template produced the two-sentence answer in approximately 9 seconds in that experiment. Default direct answers now use the actual template option, not just a prompt instruction.

## Remaining bar for recommending a switch

1. Measure the held-out pack on intended user hardware with the CPU and GPU/Metal command blocks under Continuous evidence (TTFT is recorded automatically), then add stronger project-document / multi-file coverage.
2. Fill Published targets (TTFT, p50 latency, success rate, peak RSS) only via `scripts/publish_eval_targets.py --report …` after `--scaffold` / `--dry-run` review. Do not invent cells; do not infer GPU/Metal from CPU.
3. Test with people doing the recurring tasks they currently use Claude for, and compare completed work, correction effort, and time—not just UI appearance or a few successful prompts.
4. Address the failures those evaluations find. Explicit remote providers (confirm non-loopback, secure API key, location/cost labels), local STT/TTS audio packs, and Keel Code Diff/`--shadow` staged review parity (when "Apply file changes without asking me first" is off) ship, and so does the video studio (it needs FFmpeg).
