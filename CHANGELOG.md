# Changelog

## Unreleased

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
