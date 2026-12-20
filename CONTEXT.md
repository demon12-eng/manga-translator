# Context

Working notes for whoever picks this project up next, person or AI. Update
this file with every push.

## Where things stand (2026-12-20)

| Part | State |
| --- | --- |
| Core pipeline (`crates/core`) | Done: project database with migrations and undo, import, all five stages, runner with invalidation, export. |
| Backends (`crates/backends`) | Done: ONNX Runtime (DirectML, CUDA, CoreML, CPU), llama-server lifecycle, OpenAI-compatible, Anthropic and Gemini clients, NetGate, keychain. |
| Typesetting (`crates/typeset`) | Done: bubble-shaped layout, balanced breaks, kinsoku, vertical CJK, outlines, crossbar-I rule. |
| Models and registry (`crates/models`) | Done: pinned registry, downloader, hash and structure checks. |
| CLI (`mtl`) | Done. |
| Desktop app (`app/`) | Not started. Tauri 2 + React + Konva is the plan. |
| macOS and Linux | Builds are planned for; nothing has been run there. |

### Verified on the development machine

Windows 11, Ryzen 9 5950X, 64 GB, Radeon RX 6900 XT (DirectML for ONNX, Vulkan
for llama.cpp).

- `cargo test --workspace`: 59 tests pass.
- Two test pages (Pepper&Carrot by David Revoy, CC BY 4.0, relettered in
  Japanese, plus a synthetic black-and-white page) translated end to end:
  - "Local, 8 GB GPU" (PLaMo 8B): 45 s for both pages including model loading.
  - "Local, CPU only" (Hy-MT2 1.8B): 51 s. Lower quality, as expected.
- Sound effects with the *replace* policy, CBZ and PDF export and re-import,
  `--from` re-runs.
- `mtl models download` for llama-server and PDFium, and `mtl models verify`
  for all eight installed entries.

### Not verified yet

- Cloud backends (Anthropic, Gemini, OpenAI-compatible): no API key was used.
  The request formats follow the providers' current documentation and have unit tests.
- CBR files containing images: the RAR reader was only tried on archives without pictures.
- AVIF import: decoder written, no AVIF file tried.
- CUDA and CoreML execution providers, macOS and Linux builds.
- `suggest_terms` and `retranslate`: they compile and share code with the
  tested paths, but were not run against a model.

## Decisions and deviations from the design

- **Licence clean-up.** comic-text-detector weights are GPL-3.0 at the source
  (their download page says Apache-2.0); the app downloads them on request and
  never bundles them. AVIF uses `rav1d` + `avif-parse` instead of an AGPL decoder.
- **Typeset font.** Komika is not redistributable, so Comic Neue (OFL) is the
  default. Bangers is used for replaced sound effects.
- **Sound effects.** *Replace* is automatic, not manual as the design planned.
  *Annotate* puts a small note next to the effect, inside its panel.
- **Profile storage.** A project keeps a full copy of its profile in its
  database instead of a name plus overrides. Editing a saved profile therefore
  does not change existing projects.
- **Invalidation.** Inpainting depends on which regions are erased and on the
  mask, not on their text. Context from earlier pages is not part of the
  translation hash, so fixing one page does not redo the chapter. Glossary
  changes mark only pages that contain the term.
- **Edits.** Regions the user drew, moved, skipped or restyled survive a new
  detection; new detections that overlap them are dropped.
- **Text size.** Print sizes assume a 182 mm (516 pt) page width. Dialogue on a
  page is capped at 1.2× the median size, so short lines do not shout.
- **Anthropic.** Current models reject `temperature`, so it is not sent.
  Structured output uses `output_config.format`.
- **Not in v1:** Baberu OCR (sources other than Japanese), cloud OCR and
  inpainting, Gemma 4 31B and Index-Translate in the registry (not yet checked).
- **Data folder.** `~/.manga-translator` (override with `MTL_HOME`): models,
  profiles, prompt overrides, extra fonts, keys file only if chosen.

## Next steps

1. Desktop app: home, project editor (canvas layers, region panel, mask
   painting, undo), settings (profiles, keys), model manager, glossary and
   character sheet. Audit npm packages before installing.
2. Test with a real API key (the user enters it), a CBR with pages, an AVIF file.
3. Release builds for Linux and macOS; installer.
4. Add more models to the registry after the same audit as the others.

## Conventions

- One heavy model in memory at a time; a stage loads its model once per run.
- All HTTP goes through `mt_backends::netgate::NetGate`. Never build another client.
- Every downloaded file must have a pinned URL and SHA-256 in the registry, and
  must pass `mt_models::inspect` (ONNX and GGUF only, no pickle).
- Rust: edition 2021, `rustfmt.toml` (width 115). Tests live next to the code.
