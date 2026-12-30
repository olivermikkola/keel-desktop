# What Keel Desktop can do

The full list, with limits. For the short version, see the [README](../README.md).

## Everyday assistant — Chat & Work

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

## Built-in apps & live viewers

- **Websites** — live sandboxed HTML/CSS/JS preview with Print/PDF and standalone **Export HTML**
- **Sheets** — `run_sql` with CSV files and Excel (`.xlsx`) sheets auto-mounted as typed SQLite tables (`INTEGER`/`REAL`/`TEXT`) plus a read-only `files` table, row/column counts, quick table filtering, and a preview of every sheet in a workbook. Keel can make new workbooks and change cells in existing ones without touching their formatting or other sheets
- **Docs** — Word (`.docx`) creation, editing, and preview plus Markdown viewer
- **Study** — interactive `Q:`/`A:` flashcards and multiple-choice quizzes with live score tracking and reset
- **Slides** — HTML presentation preview with slide navigation, Print/PDF export, and standalone **Export HTML**
- **Arena compare** — open a local [Keel Arena](https://github.com/olivermikkola/keel-arena) results JSON and view the offline compare / dashboard HTML from **Models → Compare test runs** (requires `python3 -m keel_arena` on PATH; see [docs/arena-compare.md](arena-compare.md))

## Build software — Code

- **Small-model tuned Rust harness (`keel-core`):** streaming SSE responses with reasoning separation and text-format tool-call fallback parsing; repeat-tool guard, active failure circuit breaker, and tool-schema-aware context-window compaction; workspace tools confined safely to the selected folder (`list_files`, `read_file`, `search_files`, `propose_edit`, `create_file`, `delete_file`, `rename_file`, `run_sql`, `run_shell`).
- **Staged diff review & approvals:** Review proposed edits file-by-file in the interactive Diff viewer (approve or reject individually or all at once, also from a paired phone, which can undo an applied edit too; or toggle auto-apply for workspace edits), while shell commands and mutating MCP calls prompt for `Allow once`, `Allow for this chat`, or `Deny`.
- **Local `stdio` MCP servers:** Configure standard MCP servers globally in Keel's OS config directory (`mcp.json`) or per-workspace in `.keel/mcp.json`. Workspace MCP servers are gated behind an explicit folder-trust toggle in **Connectors** so untrusted repos cannot auto-spawn commands.
- **Isolated checkout** runs edits and tests in a separate Git worktree based on the selected repository's HEAD. In Code, choose **Start isolated checkout**, run a test, review the patch, and choose **Apply patch to repo** when it is ready. You can undo the applied patch from the same panel.
- **Guided GitHub publishing** can commit reviewed changes on a feature branch, push the branch, and open a pull request. A failing recorded test blocks publishing. Opening a PR requires a GitHub remote and an authenticated GitHub CLI (`gh`).
- **Keel Code (CLI) in Code** drives `keel --acp` (JSON-RPC over stdio): thoughts, tool calls and diffs stream live as `session/update`, each `session/request_permission` becomes an approval card, and **Stop** sends `session/cancel`, which ends the model's answer at once. Diffs land in Diff as staged edits, and the thread's journal stays resumable from a terminal. **Code tools** (Settings → Code, or click the Engine pill in Code) picks the CLI's tool set: Minimal, Standard or Full (`keel --profile`). A `keel` from before ACP still works through `keel run --json`, without the tool set choice. Choose **Keel Code (CLI)** under Settings → Code and use **Find Keel Code…** to keep a private copy of the `keel` binary, so a different `keel` early on PATH cannot shadow it. Finish the current turn before resuming a journal in the terminal. Code shows the available command boundary: on macOS agent commands stay off until a confined Keel CLI is present, and Windows runs commands with approvals only because there is no OS sandbox equivalent to Landlock or Seatbelt. If `keel` is installed when Keel Desktop starts and you have not chosen an engine, Code uses `keel`. Without it, Code uses the built-in engine.

## Models & images

- **Local models & `llama-server` lifecycle:** Curated GGUF catalog (`Bonsai 2.5` 27B, `Bonsai 2` 4B/9B, `LFM3` 1.7B, `MiniCPM5` 2B, `Inkling 2 Mini`) with RAM/VRAM fit indicators, storage usage bar, configurable context window (`Auto` / `4K` / `8K` / `16K` / `32K` / `64K` / `128K`), and a pinned revision + SHA-256 verification for every model in the catalog.
- **Easy model discovery & bring-your-own `.gguf`:** Browse trending or searched Hugging Face GGUF repos right inside **Models → Discover** (with automatic best-quantization selection and hardware fit filtering), drag and drop `.gguf` files anywhere onto the Keel window, click **Look in my Models folder**, paste a Hugging Face repo URL or `owner/repo` string, or connect any OpenAI-compatible local or remote server (`http://127.0.0.1:8080/v1`, Ollama, LM Studio). Guided setup notices your RAM and graphics chip before recommending a model. Settings can choose Automatic, Graphics chip, or Processor; that choice reaches the runner, and a later message reuses the process when the model, context, and choice are unchanged. **Check this model** runs three short questions; a model that fails is not offered as the one for this computer (it stays installed and can still be started by hand). The status line shows answer speed, duration, and live context-window usage.
- **Optional Images:** One button downloads a picture engine and a model (about 4.9 GB) and draws on your computer. Or connect a local AUTOMATIC1111 / Forge server, or your own `stable-diffusion.cpp` program (`sd-cli`). Generate PNGs into your workspace, and use them in website/slide previews. Job history, failure states, and stop-waiting controls are included.
- **Optional Voice:** Speak a message and hear the answer, in Finnish and English. **Settings → Voice → Set up Voice** downloads everything (about 0.8 GB), and it runs on your computer.
- **Optional Short Videos:** Make a short video from your own pictures and clips. Needs FFmpeg: one button gets it on Windows and Mac, and on Linux you install it yourself.

## Optional image setup

1. Start your local AUTOMATIC1111 or Forge server with its `--api` flag and PNG output. Its models stay on that server.
2. Open **Apps → Make Pictures**, enter the loopback URL (usually `http://127.0.0.1:7860`), and click **Connect**.
3. Choose a checkpoint and output folder, write a prompt, and generate. PNGs save to `assets/keel-<id>.png`.
4. Open **Work → Websites** or **Slides** using the same folder and ask Keel to use the generated asset path.

No image model or server is needed for Chat, Work, or Code. **Stop waiting** cancels Keel's request; the image server may still finish computing. Hosted inference is not configured for this adapter.

See [the AI hub](ai-hub.md) for how optional packs work.
