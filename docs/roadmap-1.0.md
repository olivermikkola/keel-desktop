# Keel Desktop 1.0

No date. This says what 1.0 means, what works today, what does not, and in which order to fix it.
Written 2026-12-23 after using 0.8.9 for real work on a Linux mini PC with a local 27B model.

## What 1.0 means

Someone who does not know what a model server is can install Keel, do a real job with their own files, and trust the result. That gives four rules:

1. **Every button on the Apps page works after at most one download.** No addresses, ports, or program files to find.
2. **A long job finishes, or says exactly why it stopped** and carries on from there.
3. **Keel never hands over a broken file with a cheerful message.** What Keel can check itself, it checks.
4. **It is tested on Linux, Windows, and Mac by someone using it**, not only by automatic checks.

## What works today

Used in the real app, with the result checked:

| Area | What was done |
| --- | --- |
| Work | Read 16 documents and made an Excel file, one row for each. Needed the first two fixes below. |
| Excel | Read, change, and create `.xlsx`, with preview and undo |
| Check Documents | Bill, receipt, lease, and notice in Finnish: 12 of 12 answers right, each with a quote. Needed the third fix below. |
| Photo Slides | Three pictures, text written by the AI, five slides |
| Conversations and drafts | Still there after several restarts and a change of version |

Fixes that came out of this round:

- [#206](https://github.com/olivermikkola/keel-desktop/pull/206) Long jobs use the whole context window
- [#207](https://github.com/olivermikkola/keel-desktop/pull/207) New tables with split sentences are refused
- [#210](https://github.com/olivermikkola/keel-desktop/pull/210) Check Documents keeps answers that copy the option number
- [#208](https://github.com/olivermikkola/keel-desktop/pull/208) New chats start in a folder that exists
- [#209](https://github.com/olivermikkola/keel-desktop/pull/209) Readable empty-folder text in Photo Slides; the voice button opens Voice
- [#212](https://github.com/olivermikkola/keel-desktop/pull/212) Steps show which lines were read and when a search found nothing
- [#214](https://github.com/olivermikkola/keel-desktop/pull/214) Tests that failed at random; most of the edits were made by a local model
- [#215](https://github.com/olivermikkola/keel-desktop/pull/215) A model on this computer is no longer described as billed
- [keel-code #137](https://github.com/olivermikkola/keel-code/pull/137) Git works in the separate copy that Code makes
- [keel-code #136](https://github.com/olivermikkola/keel-code/pull/136) Code mode's search understands `this|that`; before, it found nothing

## What does not work well enough

| Area | Problem |
| --- | --- |
| **Make Pictures** | Asks for a local address or a program and a model file. Nothing can be installed from the app. Models that come in several files cannot be used at all. |
| **Voice** | Keel downloads the voice model, but the user must find the program that runs it (Whisper, Piper). The one speech-to-text model on offer is the smallest, and the one voice is English. |
| **Code with a local model** | Depends on the model. The same small bug: Bonsai 2.5 27B read code for 50 minutes and changed nothing; Qwen4 35B did the edits in 9 minutes. But its fix did not work, and it said it did after five lucky test runs. |
| **Engine version** | The engine Keel downloads (llama.cpp b12835) cannot load newer models such as Qwen4. The error is only in the log. |
| **Short Videos** | Needs FFmpeg, which the user must install. |
| **Keel Code engine** | Must be installed separately; without it, Code falls back to a simpler built-in engine. |
| **Waiting** | Shows "Working…" for minutes. No sign of how far it is or how long it takes. |
| **Word** | Reads `.docx` but cannot write it. Old `.doc`/`.xls` and PowerPoint are not supported. |
| **Photo Slides** | Promises social media posts but saves a web page. Instagram and the others need pictures. |
| **Library** | Empty after a month of use, because it shows only files approved in Keel. |
| **Connectors** | A folder, spreadsheets, read-only Gmail and GitHub for Keelbot jobs, and custom tools for developers. No calendar or cloud drive, and nothing that sends. |
| **Scanned papers** | Need a separate program (Tesseract), and search does not read them. |

## Not tested in this round

Voice, Short Videos, making a picture, Xbox, the `.rpm` package, and the Windows and Mac apps in daily use. "Not tested" means just that: it may work. Phone pairing and updating inside the app have worked before, but were not tried again now.

## Order of work

### 1. Pictures and Voice with one button

This changes today's rule that such programs [stay user-managed](ai-hub.md). It is the biggest gap between what the Apps page promises and what happens. Keel already does it for the AI engine: it downloads a fixed version, checks it, and starts it. Use the same way for:

- **Voice first**, because it is smaller: whisper.cpp and Piper programs, a better speech-to-text model, and a Finnish voice.
- **Pictures:** stable-diffusion.cpp and one recommended model for each memory size. Support models in several files (`--diffusion-model`, `--vae`, text encoder). Free the chat model from the graphics chip while a picture is made.
- **Short Videos:** the same for FFmpeg.
- Check the licence of every model and program before it is offered.

*Done when:* on a clean computer, Apps → Make Pictures → one download → a picture in the folder. The same for speaking a message and hearing the answer, in Finnish too.

### 2. Jobs you can trust

- Show progress: which file or step, how many are left, and time used.
- Check the finished job against the request where Keel can: number of rows, columns, files that were meant to be read.
- A clear message when a tool call was cut off, instead of a JSON error.
- Tell the model when it repeats the same search.
- Better names for conversations. One was called "The test".

*Done when:* the business test set runs on the recommended local model with no silent mistakes, and every stop explains itself.

**Keelbot jobs that always happen.** A job that misses one morning is a job nobody trusts. Built, but not yet used for weeks:

- A planned run that failed is tried again after 5, 15, and 30 minutes. A job with a folder is tried again only if it had not used any tool yet.
- Due jobs run one after another.
- The computer does not fall asleep by itself while a job works. Closing a laptop's lid still puts it to sleep.
- A late run says whether the computer was asleep or Keel was closed.
- A question nobody answers for 12 hours counts as no. The job goes on, and the result says what it was not allowed to do.
- A job can run once, on chosen weekdays, or when its folder changes.

The steps between tries and the idea of explaining late runs come from [Hermes Agent](https://github.com/NousResearch/hermes-agent), and holding the computer awake from Botato. No code was copied.

Still to do:

- Use Gmail and GitHub with real accounts. So far they have only met stand-ins.
- Try real sleep on a laptop, and keeping awake on Windows and Mac. So far they are only built and tested there automatically.

*Done when:* three jobs run for ten weekdays on a real computer, and all 30 runs either finished or say clearly why not.

### 3. Office files

- Write and edit Word files, with the same preview and undo as Excel.
- Excel: insert rows and add sheets to an existing file.
- Photo Slides: save as PNG pictures.
- Read PowerPoint. Read scanned papers without installing anything.

*Done when:* a letter, an offer, and a report can be made, changed, and opened in Word without broken formatting.

### 4. Real use on Windows and Mac

- Install, first start, one Work job, one Excel file, update, uninstall: by hand on a real Windows PC and a real Mac.
- Measure the recommended models on Apple Metal and fill the empty rows in [everyday readiness](everyday-readiness.md).
- Phone pairing on all three.

*Done when:* the same checklist passes on all three systems for two releases in a row.

### 5. Code mode

Keel Code is its own project and does the work here. Desktop needs:

- The same small bug fixed by a local model from start to finish, as a repeatable test. The result must be measured, not taken from the model's own report.
- A clear recommendation of which local models are good enough for code. Qwen4 35B is the first candidate; it used about 21 GB of memory and needs a newer engine.
- Update the engine, and say "this model needs a newer engine" when that is the reason.
- For a test that fails only sometimes: run it many times before and after the change.
- The Keel Code program included in the installer.
- The same progress display as Work.

### 6. Before calling it 1.0

- Library shows what the user actually made and used.
- Help text, first start, and error messages read by someone who has never seen the app.
- Keyboard use, text size, and contrast checked.
- A week of daily use without a lost message, a lost file, or a crash.

## Can wait until after 1.0

- Calendar and cloud drive connectors, and sending mail. Useful, but they need sign-ins, permissions, and protection against instructions hidden in messages. Better done well later than half-done now.
- Company management features.
- More video features.

## Open questions

- Should a new Work chat take over the folder from Code? Today it does. It is handy for one project and confusing for others.
- Which picture model? It must fit in ordinary memory and have a licence that allows this.
