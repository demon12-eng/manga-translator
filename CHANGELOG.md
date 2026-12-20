# Changelog

## Unreleased

### 2026-12-20: desktop app

- Tauri 2 app with a home screen, page editor, glossary and character panel,
  settings (profiles, API keys, model manager) and export.
- Editor: original, cleaned and translated views; boxes you can move, resize,
  draw, delete and reorder; mask painting; per-bubble style; retranslate one
  line; undo and redo. Pages are re-lettered at once after an edit.
- Translation requests in one batch now own their data, so the runner can be
  used from other threads.

### 2026-12-20: pipeline and command line

- Rust workspace: backends, models, typeset, core, cli.
- Import of images, folders, CBZ/ZIP, CBR, PDF and AVIF, with optional
  denoise, descreen, upscale and webtoon slicing.
- Detection, OCR, translation (bundled llama.cpp, OpenAI-compatible, Anthropic,
  Gemini), inpainting and typesetting, with resumable runs and per-stage
  invalidation.
- Project database with migrations, undo and redo, glossary and character sheet.
- Export to PNG, JPG, WebP, CBZ, PDF and the script as JSON or text.
- Model registry with pinned hashes, structure checks and a downloader.
- Three starter profiles.
- `mtl` command.
