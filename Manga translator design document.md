# Manga translator: design document

Dec 20, 2026 · @yuri

## Overview

The app is a free, open-source desktop program that translates manga pages on the user’s own machine. Each step of the pipeline runs either on a local model or on a cloud model the user pays for directly with their own API key. When every step is set to local, no page, text or image leaves the computer.

It replaces paid services such as mangatranslate.com, which charge per page through credit plans. The user pays nothing to the app’s authors; any cost is the user’s own API usage or electricity.

**Goals**

- A five-step pipeline: detect text → OCR → translate → inpaint → typeset.
- A backend chosen per step: local model, local model server, or a cloud provider with the user’s key.
- A verifiable local-only mode with zero network traffic during processing.
- An editor between steps, so a user can correct OCR or translation and re-run only what follows.
- Runs on ordinary hardware: CPU-only works, and a GPU makes it faster.

**Non-goals for v1**

- No hosted service, accounts, payments or telemetry.
- No browser extension or in-page translation on reading sites.
- No training or fine-tuning of models inside the app.
- No downloading of manga from websites; the user supplies the files.

## Requirements

**Functional**

| ID | Requirement |
| --- | --- |
| F1 | Import JPG, PNG, WebP, AVIF, PDF, CBZ/ZIP and CBR; one import = one project (a chapter or volume). |
| F2 | Detect speech bubbles, text inside bubbles and free-floating text (narration, sound effects) on every page. |
| F3 | Read horizontal and vertical text, including furigana, with OCR. |
| F4 | Translate all text on a page, or a run of pages, in one request so the model sees context and reading order. |
| F5 | Per project, keep a glossary of names and terms that every translation request includes. |
| F6 | Erase the original lettering by inpainting the text regions. |
| F7 | Typeset the translation into each region: fit, wrap, font choice and size; vertical text for CJK targets. |
| F8 | Let the user edit boxes, OCR text, translations and typeset text, then re-run only the steps after the edit. |
| F9 | Choose the backend and model per step; save these choices as named profiles. |
| F10 | Export pages as PNG/JPG/WebP, CBZ or PDF; optionally export the translation script as JSON or text. |
| F11 | Run headless from a command line for batch jobs, using the same pipeline and project format. |

**Non-functional**

| ID | Requirement |
| --- | --- |
| N1 | Privacy: in local-only mode the process opens no network connections except model downloads the user approves. |
| N2 | Transparency: the UI shows, per step, whether it runs locally or which provider it calls and what it sends. |
| N3 | Hardware: detection, OCR and inpainting run on CPU; a GPU is optional for all steps. |
| N4 | Memory: only one heavy model is loaded at a time, so the pipeline fits the largest single model’s footprint. |
| N5 | Resumable: a crash or cancel loses no finished step; restarting continues from the last saved result. |
| N6 | Platforms: Windows 10+, macOS 13+ (Apple Silicon), Linux x86-64. |
| N7 | Install size under 300 MB before models; models download on first use. |
| N8 | Licence: Apache-2.0 for the app; each bundled or downloaded model’s licence is shown before download. |

## Architecture

One Rust core drives the pipeline for both the desktop app and the CLI. Each stage calls one of three backends, and only the translate stage can reach the network.

*Diagram: Each stage runs locally unless its profile names a cloud provider (architecture · UI, core, three backend types, project store)*

The runner reads and writes all state through the project folder, so the UI, the CLI and a resumed run all see the same results.

## Pipeline stages

Each stage reads the previous stage’s saved output and writes its own; no stage talks to another directly. Only translation needs a large model, so only translation gets a cloud option in v1.

| Stage | Input → output | Default local model | Local runtime | Cloud option |
| --- | --- | --- | --- | --- |
| 1. Detect | Page image → regions (box, polygon, class: bubble, text in bubble, free text) + text mask | [ogkalu/comic-text-and-bubble-detector](https://huggingface.co/ogkalu/comic-text-and-bubble-detector) (RT-DETR-v2); fallback comic-text-detector | ONNX Runtime | None |
| 2. OCR | Region crops → source text, direction, confidence | [manga-ocr](https://github.com/kha-white/manga-ocr) for Japanese; [Baberu OCR](https://huggingface.co/genshiai-daichi/baberu-ocr) for JA/ZH/EN | ONNX Runtime | v2: a vision model reads crops |
| 3. Translate | All page text + glossary + optional page image → translated text per region | PLaMo 3 Translate 8B; Hy-MT2 7B; Gemma 4 31B for high-end GPUs | llama-server (GGUF) | Any OpenAI-compatible provider, Anthropic, Gemini |
| 4. Inpaint | Page image + text mask → clean page | LaMa | ONNX Runtime | None |
| 5. Typeset | Clean page + translations + style → final page | None (layout code) | In-process | None |

**Stage notes**

- **Import (optional preprocessing).** Runs locally before detection: denoise or descreen scanned paper raws, upscale low-resolution pages, and slice long webtoon strips into page-sized chunks at the gaps between panels, then stitch them back on export. Originals stay untouched in `source/`; processed copies go to `prepared/`.
- **Detect.** Free-text regions are flagged so the user can skip them. Sound effects drawn into the art are tagged `sfx` and follow the project’s SFX policy. Regions are ordered right-to-left, top-to-bottom for manga, left-to-right for comics; the user can reorder.
- **OCR.** Crops are rotated for vertical text before recognition. Low-confidence results are highlighted in the editor.
- **Translate.** One request per page by default, or per N pages (setting). The model returns JSON keyed by region ID, so output maps back to boxes without guessing. Invalid JSON triggers one retry, then a per-region fallback. The prompt template always carries the honorific policy, the SFX policy, the glossary and the character sheet (each named character’s speech style), so voices stay consistent across chapters.
- **Inpaint.** Two fills. Text on a plain bubble interior gets a flat fill with the sampled background colour, which is instant and leaves no smudge. LaMa runs only where text sits over art or screentone. The mask is a pixel-level text mask (comic-text-detector’s segmentation output, kept only inside detected regions) dilated by a few pixels, not the whole bubble, so screentone and art around the text survive.
- **Typeset.** Binary search on font size to fit the region; line breaks follow target-language rules. Vertical layout for Japanese or Chinese output. English output follows standard comic lettering conventions (bold for emphasis, the crossbar I only for the pronoun, consistent ellipses and dashes). If text does not fit at the minimum size, the box grows within the bubble outline; if it still does not fit, the region is flagged for review rather than set smaller.
- **SFX policy** (per project): *Leave* keeps the art untranslated; *Annotate* keeps the art and places a small translation beside it, the usual scanlation choice; *Replace* erases and re-letters it, manual in v1.
- **Fonts.** The app bundles only fonts whose licence allows redistribution, such as SIL Open Font License fonts from Google Fonts. Users can add any other comic font installed on their system.

## Backends

Three backend types cover every stage. A stage depends on a backend trait, never on a provider, so adding a provider never touches pipeline code.

| Backend | Used by | How it runs | Covers |
| --- | --- | --- | --- |
| `OnnxBackend` | Detect, OCR, Inpaint | In-process via ONNX Runtime; execution provider picked at start: CUDA, DirectML, CoreML, else CPU | All vision models shipped as `.onnx` |
| `OpenAICompatBackend` | Translate | HTTP to `{base_url}/v1/chat/completions` | Bundled llama-server, user’s Ollama or LM Studio, OpenRouter, OpenAI, DeepSeek, most other providers |
| `NativeBackend` | Translate | HTTP to the provider’s own API | Anthropic Messages API, Gemini API |

Local and cloud translation share one client: the bundled llama-server is just `OpenAICompatBackend` with `base_url = http://127.0.0.1:<port>`.

**Core interfaces (Rust)**

```rust
trait Stage {
    const KIND: StageKind;
    fn inputs_ready(&self, page: &Page, db: &Db) -> bool;
    async fn run(&self, pages: &[PageId], ctx: &RunCtx) -> Result<()>;
}

trait VisionModel {               // OnnxBackend implements this
    fn load(&mut self, device: Device) -> Result<()>;
    fn unload(&mut self);
    fn infer(&self, input: Tensor) -> Result<Tensor>;
}

trait Translator {                // OpenAICompat and Native implement this
    fn egress(&self) -> Egress;   // Local | Remote { host, sends_images }
    async fn translate(&self, req: TranslateRequest) -> Result<TranslateResponse>;
}
```

`TranslateRequest` carries source and target language, the page’s regions in reading order (ID + text), the glossary, the previous page’s translations as context, and an optional page image. `TranslateResponse` is a map from region ID to translated text. Prompt templates live in editable files, not in code.

**Error handling**

- HTTP 429 and 5xx: exponential backoff, 3 retries, then the page is marked failed and the run continues.
- Auth errors stop the run at once and point to the settings page.
- Every request and response is logged to the project (keys redacted), so a bad translation can be traced to its prompt.

## Execution model

The runner goes stage by stage across all pages, not page by page, so each model loads once per run and only one heavy model is in memory at a time.

**Run loop**

1. Build the work list: for each stage in order, the pages whose input is newer than that stage’s output, or which have no output.
2. For the first stage with work: load its model once.
3. Run it over every page in the list, in batches sized to available memory. Commit each page’s result to the database as it finishes.
4. Unload the model and free GPU memory.
5. Repeat for the next stage until the list is empty or the user cancels.

**Invalidation.** Every stage output stores the hash of its inputs plus the model ID and settings that produced it. Editing an OCR line marks only that page’s translate, inpaint and typeset outputs stale. Changing the translation model marks translate and typeset stale for all pages, but never detect or OCR.

**Concurrency**

- Vision stages: one model, batched inference; CPU threads set by ONNX Runtime.
- Local translation: one llama-server, requests sequential (parallel slots optional when VRAM allows).
- Cloud translation: N concurrent requests (default 4, configurable) to stay under provider rate limits.
- Inpaint can overlap with cloud translation, since translation then uses no local GPU.

**llama-server lifecycle**

- Shipped as a sidecar binary per platform (CUDA, Vulkan, Metal and CPU builds); the app picks the build at first run.
- Started when the translate stage begins, bound to `127.0.0.1` on a free port, never `0.0.0.0`.
- Health-checked on `/health` until ready, with a 120 s timeout for large models.
- Stopped when the stage ends, the app quits or the user cancels; a crashed server is restarted once.
- If the user points to their own Ollama or LM Studio instead, the app does not start or stop anything.

**Memory check.** Before loading, the runner compares the model’s listed memory need with free VRAM and RAM. If it does not fit, it offers a smaller quantisation, CPU offload, or a cloud backend, instead of crashing mid-run.

## Data model

A project is one self-contained folder: SQLite for structured data, plain files for images. Import copies the source pages into the project, so the user’s original files are never read again or modified.

**Folder layout**

```text
My Manga Ch01/
  project.db            SQLite: pages, regions, text, runs, settings
  source/               copied originals, renamed 0001.png, 0002.png …
  prepared/             preprocessed copies (denoised, upscaled, sliced), only if enabled
  masks/                text masks per page (PNG, 1-bit)
  clean/                inpainted pages
  output/               typeset pages
  logs/                 translation requests and responses, keys redacted
```

**Schema (SQLite)**

```sql
CREATE TABLE page (
  id          INTEGER PRIMARY KEY,
  seq         INTEGER NOT NULL UNIQUE,      -- reading order in the chapter
  source_path TEXT NOT NULL,
  width       INTEGER NOT NULL,
  height      INTEGER NOT NULL,
  sha256      TEXT NOT NULL
);

CREATE TABLE region (
  id          INTEGER PRIMARY KEY,
  page_id     INTEGER NOT NULL REFERENCES page(id) ON DELETE CASCADE,
  seq         INTEGER NOT NULL,             -- reading order on the page
  kind        TEXT NOT NULL CHECK (kind IN ('bubble_text','free_text','sfx')),
  bbox        TEXT NOT NULL,                -- JSON [x, y, w, h]
  polygon     TEXT,                         -- JSON [[x, y], …]
  direction   TEXT CHECK (direction IN ('h','v')),
  skip        INTEGER NOT NULL DEFAULT 0,   -- user chose not to translate
  edited      INTEGER NOT NULL DEFAULT 0    -- user moved or redrew it
);

CREATE TABLE region_text (
  region_id   INTEGER PRIMARY KEY REFERENCES region(id) ON DELETE CASCADE,
  source_text TEXT,
  ocr_conf    REAL,
  target_text TEXT,
  source_edited INTEGER NOT NULL DEFAULT 0,
  target_edited INTEGER NOT NULL DEFAULT 0,
  style       TEXT                          -- JSON: font, size, colour, align
);

CREATE TABLE stage_output (
  page_id     INTEGER NOT NULL REFERENCES page(id) ON DELETE CASCADE,
  stage       TEXT NOT NULL,                -- detect|ocr|translate|inpaint|typeset
  input_hash  TEXT NOT NULL,                -- hash of inputs + model + settings
  model_id    TEXT NOT NULL,
  status      TEXT NOT NULL CHECK (status IN ('ok','failed','stale')),
  error       TEXT,
  finished_at TEXT NOT NULL,
  PRIMARY KEY (page_id, stage)
);

CREATE TABLE glossary (
  id          INTEGER PRIMARY KEY,
  source_term TEXT NOT NULL UNIQUE,
  target_term TEXT NOT NULL,
  note        TEXT
);

CREATE TABLE run (
  id          INTEGER PRIMARY KEY,
  started_at  TEXT NOT NULL,
  finished_at TEXT,
  profile     TEXT NOT NULL,                -- JSON snapshot of the settings used
  egress      TEXT NOT NULL                 -- JSON: hosts contacted, bytes sent
);
```

The character sheet sits beside the glossary and is sent with every translation request:

```sql
CREATE TABLE character (
  id          INTEGER PRIMARY KEY,
  source_name TEXT NOT NULL UNIQUE,
  target_name TEXT NOT NULL,
  voice       TEXT        -- e.g. 'blunt, rough slang, calls himself ore'
);
```

**Rules**

- WAL mode, one writer (the runner), many readers (the UI).
- A page result commits in one transaction: files are written to a temp name, renamed, then the row is committed.
- User edits set the `*_edited` flags; a re-run never overwrites an edited value unless the user asks.
- Schema changes go through numbered migrations stored in `project.db` itself.

## Configuration

Settings are grouped into **profiles**: one named set of per-stage choices. A project stores the profile name it uses plus any overrides. Profiles are TOML files in the user’s config folder, so they can be shared or kept in git.

```toml
name = "Local JA-EN, 8 GB GPU"
source_lang = "ja"
target_lang = "en"
local_only = true

[detect]
backend = "onnx"
model = "comic-text-and-bubble-detector"
device = "auto"                 # auto | cuda | directml | coreml | cpu

[ocr]
backend = "onnx"
model = "manga-ocr"

[translate]
backend = "llama-server"         # llama-server | openai-compat | anthropic | gemini
model = "plamo-3-translate-8b-q4_k_m"
pages_per_request = 1
include_page_image = false
context_pages = 1                # previous page's translations sent as context
temperature = 0.2

[inpaint]
backend = "onnx"
model = "lama"
mask_dilate_px = 4

[typeset]
font = "Komika"
min_size_pt = 8
max_size_pt = 28
```

A cloud profile changes only the translate block:

```toml
[translate]
backend = "anthropic"
model = "claude-sonnet-5-5"
api_key_ref = "keychain:manga-translator/anthropic"
include_page_image = true
```

Import and style options are profile settings too:

```toml
[import]
denoise = false                  # for scanned paper raws
descreen = false
upscale_below_px = 1200          # upscale pages narrower than this; 0 = off
slice_long_strips = "auto"       # webtoons: auto | on | off

[style]
honorifics = "keep"              # keep (-san, -kun) | adapt (natural English)
sfx = "annotate"                 # leave | annotate | replace
```

**Rules**

- `local_only = true` makes the app refuse to start any stage whose backend is remote; the profile cannot be saved in an inconsistent state.
- API keys are never written into profiles. `api_key_ref` points to the OS keychain entry.
- `openai-compat` takes `base_url` plus an optional key, which covers Ollama (`http://127.0.0.1:11434`), LM Studio, OpenRouter and similar.
- The app ships three starter profiles: *Local, CPU only*; *Local, 8 GB GPU*; *Cloud translation, rest local*.

## Privacy and security

The privacy claim is enforced in code and visible in the UI, not just stated in the README.

**Local-only mode**

- All outbound HTTP goes through one `NetGate` module. In local-only mode it allows only `127.0.0.1` (the llama-server sidecar) and nothing else.
- Model downloads are a separate, explicit action outside a run, each confirmed by the user, with the file, host and size shown.
- No telemetry, crash reporting or update check runs unless the user turns it on; each is a separate setting, off by default.

**What leaves the machine when a stage is remote**

| Setting | Sent to the provider |
| --- | --- |
| Translate, `include_page_image = false` | OCR text of the page’s regions, glossary, previous page’s translations |
| Translate, `include_page_image = true` | All of the above plus the full page image |

The run bar shows a badge per stage (*Local* or the provider’s host) before the run starts. Each run records the hosts contacted and bytes sent in the `run.egress` column.

**Keys and secrets**

- Stored in the OS keychain: Windows Credential Manager, macOS Keychain, Secret Service on Linux. A plain-file fallback exists only if the user picks it, with a warning.
- Never written to logs, profiles, project files or crash dumps; the logger redacts any `Authorization` or `x-api-key` header.

**Supply chain**

- The model registry pins each file’s URL and SHA-256; a mismatch deletes the file and fails loudly.
- Model formats are ONNX and GGUF only; no pickle-based `.pt` or `.bin` files are loaded, since those can run code.
- llama-server binaries are pinned to a release and verified by hash at first run.
- Imported archives are unpacked with path checks (no `../` escapes) and size limits.

## UI and editor

The main window is a page editor with a thumbnail strip on the left, the page canvas in the middle and a region panel on the right.

**Screens**

- **Home:** recent projects, *New project from files*, model manager, profiles.
- **Project:** thumbnail strip with a per-page status dot for each stage; run bar at the top with the profile, stage badges (local or provider), *Run*, *Run from stage*, *Cancel*.
- **Settings:** profiles, API keys, model manager, storage location, local-only switch.

**Canvas layers** (each can be toggled)

1. Source page
2. Detected regions with reading-order numbers
3. Text mask
4. Clean (inpainted) page
5. Typeset translation

**Region panel**, for the selected region: source text (editable), OCR confidence, translation (editable), style (font, size, alignment, colour, outline), *Skip* toggle, *Retranslate this region*.

**Editing actions**

- Draw, move, resize, merge, split or delete a region; drag to reorder reading order.
- Paint or erase the mask by hand, then re-inpaint that page only.
- Before/after slider between source and output.
- Undo and redo for every edit, stored per project.
- Keyboard-first: next/previous region, next low-confidence region, accept and move on.

**Glossary panel:** a two-column table of source and target terms, filled by hand or by *Suggest terms* (asks the translation backend to list recurring names from the OCR text).

## Model management

Models are not bundled; the app downloads them on first use from a registry file that ships with each release.

**Registry entry**

```toml
[[model]]
id = "plamo-3-translate-8b-q4_k_m"
stage = "translate"
format = "gguf"
url = "https://huggingface.co/<org>/<repo>/resolve/<commit>/<file>.gguf"
sha256 = "…"
size_bytes = 0                  # filled at release time
min_memory_gb = 7
languages = ["ja-en", "en-ja"]
license = "…"
license_url = "…"
```

- URLs pin a Hugging Face commit, not `main`, so a file cannot change under the same name.
- Models live in one shared cache folder (configurable), not inside projects, so several projects reuse one copy.
- The model manager lists installed models, their size and licence, and deletes unused ones.
- Users can add a custom model: any `.onnx` matching a stage’s input/output contract, or any `.gguf` for translation.
- Vision models without an official ONNX file are exported once by the project maintainers (Hugging Face Optimum or `torch.onnx.export`) and hosted in the project’s own Hugging Face repo with the original licence.

**Hardware tiers for local translation** (measured figures from a [40-system translation benchmark](https://towardsdatascience.com/i-tested-40-translation-systems-local-llms-kept-up-until-the-hard-cases/))

| Tier | Memory for the translation model | Default model | Alternatives |
| --- | --- | --- | --- |
| Low | Under 4 GiB | PLaMo 3 Translate 2B | Index-Translate 2B |
| Mid | Under 8 GiB | PLaMo 3 Translate 8B | Hy-MT2 7B (6.55 GiB) |
| High, fast | About 18.5 GiB | Hy-MT2 30B-A3B | Index-Translate 35B-A3B |
| High, best quality | About 20 GiB | Gemma 4 31B IT | none |

The same benchmark found local models close to cloud models on ordinary sentences but far behind on hard cases. The UI states this beside the backend choice. Detection, OCR and LaMa together are small enough for CPU; their exact sizes are measured in milestone 1.

## Tech stack

The proposed stack is Rust for the core and Tauri 2 for the desktop shell. It gives small installers, one native binary per platform and no Python runtime to ship. The main alternative is listed under open decisions.

| Layer | Choice | Why |
| --- | --- | --- |
| Desktop shell | Tauri 2 | Small installer, native webview, sidecar support for llama-server |
| Core | Rust (tokio) | One binary for GUI and CLI; safe concurrency for the runner |
| Vision inference | ONNX Runtime via the `ort` crate | CUDA, DirectML, CoreML and CPU from one API |
| LLM, local | llama.cpp `llama-server`, sidecar | GGUF models, OpenAI-compatible API |
| LLM, cloud | `reqwest` + own thin clients | Three clients: OpenAI-compatible, Anthropic, Gemini |
| Storage | SQLite via `rusqlite`, WAL | One file per project; easy to inspect |
| Images | `image`, `fast_image_resize` | Decode, crop, resize |
| Text layout | `cosmic-text` + `tiny-skia` | Shaping, wrapping, CJK fonts, headless rendering for the CLI |
| Archives / PDF | `zip`, `unrar`, `pdfium-render` | CBZ, CBR, PDF import and export |
| Secrets | `keyring` crate | OS keychain on all three platforms |
| UI | TypeScript + React, canvas via Konva | Layered editor, drag handles, zoom |
| CLI | `clap` | Batch runs: `mtl run ./Ch01 --profile local-8gb` |

**Repository layout**

```text
manga-translator/
  crates/
    core/          pipeline runner, stages, invalidation, project DB
    backends/      onnx, openai_compat, anthropic, gemini, netgate
    typeset/       layout and rendering
    models/        registry, downloader, hash checks
    cli/           mtl command
  app/
    src-tauri/     Tauri commands bridging UI to core
    ui/            React front end
  registry/        models.toml per release
  prompts/         translation prompt templates
  profiles/        starter profiles
  tools/export/    scripts to export vision models to ONNX
  docs/
```

The GUI and the CLI call the same `core` crate, so every pipeline feature can be tested without the UI.

## Milestones

The build order de-risks the hardest unknown first: whether every vision model runs from Rust through ONNX. The CLI comes before the GUI, so the pipeline is proven without UI work. No dates are set yet.

*Diagram: Each milestone ends at a test that must pass before the next starts (roadmap · 5 milestones, each with a pass/fail gate)*

Cloud backends come after the editor on purpose. A fully local app is the product’s main promise, so it must work alone first.

## Open decisions

Each row has a working default that the rest of this document assumes; changing one changes the sections named.

| Decision | Working default | Alternative | Affects |
| --- | --- | --- | --- |
| Core language | Rust + Tauri 2 | Python + PySide6: faster to prototype, reuses existing Python model code, but larger installs (PyTorch) and a Python runtime to ship | Tech stack, Backends, Execution model |
| v1 language pairs | Japanese → English only | Add Korean and Chinese sources in v1 (needs Korean/Chinese OCR models and right-to-left vs left-to-right order rules) | Pipeline stages, Model management |
| Start from scratch or fork | From scratch, reusing ideas and Apache-2.0 code where it helps | Fork comic-translate (Apache-2.0, Python) or contribute the BYOK and local-only work upstream | Everything |
| App licence | Apache-2.0 | GPLv3, which allows reusing BallonsTranslator code but makes the whole app GPL | Requirements N8 |
| Cloud OCR and inpainting | Not in v1 | Allow a vision model for OCR and an image model for inpainting | Backends, Privacy |
| Target users | Readers translating for themselves | Scanlation teams: adds shared glossaries, review status per page, project sharing | UI, Data model |
| Platform priority | Windows and Linux first, macOS second | All three from v0.1 | Milestones |

## References for implementers

Scanlation practice that the stages above copy, mostly found through the [QuicksandScans resource list](https://quicksandscans.wordpress.com/resources/):

| Resource | Used for |
| --- | --- |
| [Blambot: Comic Book Grammar & Tradition](https://blambot.com/pages/comic-book-grammar-tradition) | Typeset rules for English lettering |
| [Sara Linsley’s lettering tutorials](https://github.com/saraoswald/lettering-tutorials/wiki) | Typesetting and lettering practice |
| [Manga Studies SFX glossary](http://mangastudies.com/sfx/?viewALL=EN), [Tofugu onomatopoeia guide](https://www.tofugu.com/japanese/japanese-onomatopoeia/), [Jaded Network SFX](http://thejadednetwork.com/sfx/) | SFX dictionary for the prompt and the *Annotate* policy |
| [SmartStitch](https://github.com/MechTechnology/SmartStitch/blob/main/README.md) | Reference for slicing and restitching webtoon strips |
| [fft-descreen](https://github.com/6o6o/fft-descreen) | Reference for descreening scanned pages |
| [waifu2x-ncnn-vulkan](https://github.com/nihui/waifu2x-ncnn-vulkan) | Reference for denoising and upscaling |
| [Google Fonts](https://fonts.google.com/) | Redistributable fonts to bundle |
