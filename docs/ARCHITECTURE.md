# Architecture

```text
crates/
  backends/   everything that runs a model or touches the network
  models/     registry, downloader, hash and structure checks
  typeset/    text layout and drawing (cosmic-text + tiny-skia)
  core/       project database, import, stages, runner, export
  cli/        the `mtl` command
app/          desktop app: src-tauri/ (Rust commands), ui/ (React + Konva)
registry/     models.toml: every downloadable file, pinned
prompts/      translation prompt templates (user copies in ~/.manga-translator/prompts win)
profiles/     starter profiles
assets/fonts/ bundled OFL fonts
```

## Project folder

```text
My Chapter project/
  project.db   SQLite (WAL): pages, regions, text, stage outputs, glossary,
               characters, runs, settings (the profile), undo
  source/      originals, as imported
  prepared/    rotated, AVIF-decoded, cleaned, upscaled or sliced copies
  masks/       lettering mask per page (and undo copies of painted masks)
  clean/       inpainted pages
  output/      typeset pages
  logs/        translation requests and replies (keys redacted), llama-server log
```

Migration 2 adds to the design's schema: `page.prepared_path`, `page.strip`
(slices of one webtoon strip), `page.mask_edited`, `region.bubble`,
`region_text.review`, and the `setting` and `undo` tables.

Migration 4 adds `lang_text`, `lang_output` and `lang_list`: when the target
language changes, the translations, lettered pages (`output/` becomes
`output.<lang>/`) and the glossary of the old language are put aside and those
of the new one brought back. Detection, OCR and cleaning are shared.

Migration 5 adds the tables of the story check (see below) and
`character.drafted`. `novel.db` gets the same tables in its migration 2.

## Book projects (novels)

```text
My Book project/
  novel.db   SQLite: chapter, block (paragraph, heading, picture or break,
             with the source text), trans (one row per block and language,
             with an `edited` flag), list (glossary and characters per language),
             setting (the profile)
  images/    pictures from the book, named by hash
  logs/      translation requests and replies
```

`core/src/novel/read.rs` reads EPUB, DOCX, TXT, Markdown and HTML into
chapters and blocks; `novel/write.rs` writes EPUB 3, DOCX, TXT, Markdown and
HTML. `Engine::translate_novel` batches paragraphs by a character budget taken
from the model's context size, sends the previous paragraphs as context, asks
again once for paragraphs a reply left out, and never replaces an edited
translation. The prompts are `prompts/novel.system.md` and `novel.user.md`.

## Runner

`Engine::run` goes stage by stage across all pages:

1. For each page, a stage is due when its saved output is missing, failed, or
   was made from different inputs (`input_hash`), or when `--from` forces it.
   A page is skipped while a stage it needs has no good result.
2. The stage's model is loaded once, the pages run in order, and each page's
   result is committed in one transaction (files are written to a temporary
   name first).
3. The model is dropped before the next stage starts.

Dependencies: detect → OCR → translate → typeset, and OCR → inpaint → typeset.
With a cloud translator, inpainting runs at the same time as translation.

What each hash covers:

| Stage | Inputs |
| --- | --- |
| Detect | page image, detect settings, reading order |
| OCR | regions (id, box, whether in a bubble), model |
| Translate | regions' source text, kind and skip; glossary terms that occur on the page; characters (gender and who they are only for the general prompt; never what the story check drafted); the prompt templates the model's prompt style uses; languages; style rules; backend and model settings |
| Inpaint | page image, boxes of erased regions, the mask, model, dilation |
| Typeset | inpaint result, regions' boxes, source and translated text and style, typeset settings, SFX policy, target language |

Every hash also covers the stage's code version (`VERSIONS` in
`crates/core/src/runner.rs`), raised when a stage's output changes for the same
inputs.

## Stages

- **Detect**: RT-DETR boxes (bubble, text in bubble, free text) and the
  comic-text-detector mask. Text is assigned to the smallest bubble that holds
  it; a bubble with masked lettering but no text box gets one. Boxes in the
  same bubble, and side-by-side vertical columns outside bubbles, are joined
  into one region. Panels come from
  a recursive cut along page gutters, straight first, then slanted up to a
  fifth of the length they cross (`core/src/order.rs`); regions are read
  panel by panel.
- **OCR**: the reader depends on the source language (`SOURCE_LANGS` in
  `core/src/profile.rs`). For other languages than Japanese, PaddleOCR reads
  each region line by line (`backends/src/vision/paddle.rs`): lines are cut
  from the ink profile, padded in the background colour, read with CTC
  decoding and joined (hyphenated words rejoined; no spaces for Chinese).
  For Japanese: manga-ocr on each region with a small margin; a line more than four
  times as wide as it is high is read in pieces cut between letters. The
  decoder runs on the CPU (it is called once per character with growing
  input). Short kana outside bubbles is a sound effect unless it is lettered
  at the page's dialogue size.
- **Translate**: see `crates/core/src/translation.rs` and
  `crates/backends/src/translate.rs`. Three prompt styles: JSON keyed by region
  for general models, Hy-MT2's structured prompt, and PLaMo's line-by-line chat.
  Missing lines are retried once, then one at a time.
- **Inpaint**: the mask takes the marks lying mostly inside erased regions,
  each mark whole, and is dilated. If the
  background around a region is one flat colour, strokes the mask missed are
  added (only ink reachable from the lettering, so screentone outside the
  bubble stays) and the area is filled flat. Otherwise LaMa runs on a window
  around the region.
- **Typeset**: the bubble interior is found by flood fill on the clean page,
  with an ellipse as fallback, and shared between regions in the same bubble.
  The largest size whose best line breaks fit is chosen by binary search. Line
  breaks are scored for evenness and for where a reader pauses; stranded short
  words and syllable splits are used only under the conditions in
  [LETTERING.md](LETTERING.md). The original lettering size, measured from the
  text mask, marks shouts (larger, shout font) and asides (smaller). Ordinary
  dialogue on a page shares one size. Text that still does not fit is set at
  the minimum size and flagged.

## Story check

Optional, after translation, for comics and novels (`crates/core/src/story.rs`
and `story/`). It works on any project that implements `StoryProject`: units
(a page, or up to 1,200 characters of a chapter) of lines with an ID, the
original and the current translation.

1. The review model (`[review]` in the profile) is started through the same
   `Session` as the translator, under the same `busy` lock and local-only
   rules, so the translator's server is already closed. Thinking is turned off
   for the bundled server, since it would use up the reply limit.
2. If notes were never drafted, the model reads the whole text in parts and
   returns a summary and the characters. `merge` fills only empty or earlier
   drafted fields and marks them as drafted; editing a field removes the mark.
3. Each unit is translated again from the original text, the unit before and
   after it, the notes and the glossary. The request is built from IDs and
   source text only, so the current translation cannot leak into it. Lines left
   out are asked for once more; a unit without any answer is reported and the
   run goes on.
4. `compare` (`story/compare.rs`) looks at both versions and gives a reason or
   nothing. Each unit is saved as it is done.

| Table | Holds |
| --- | --- |
| `person` | Gender and who someone is, for the whole book. Names and voices stay per language |
| `story_check` | Per unit and language: a hash of what the second version was made from, and that version |
| `suggestion` | Per line and language: the suggestion, the text and original it was made for, and whether it is open, kept or used |

The notes are in `setting` under `story`. The hash covers the original text
around the unit, notes, characters, glossary terms, prompts and model, but not
the current translation: when only that changed, the kept second version is
compared again without a model. A suggestion is shown only while its line reads
as it did when it was made and was not typed by the user.

## Desktop app

- `app/src-tauri/src/lib.rs` holds one `Engine` and the open `Project`, and
  exposes them as commands (`pages`, `regions`, `edit_regions`, `set_mask`,
  `run_pipeline`, `undo`, `export_project`, `download_model` and so on). One
  job runs at a time; **Stop** cancels it.
- Run progress, import counts, download progress and the story check arrive as
  `run`, `import`, `download` and `story` events.
- Page pictures are served by the `mtl://` protocol (`http://mtl.localhost/` on
  Windows) from the open project's `source`, `prepared`, `masks`, `clean` and
  `output` folders only, and only files named `NNNN.png|jpg|webp|avif`.
- The home screen asks whether to translate comics or novels and remembers
  the choice. Book projects open in `NovelEditor`; the backend holds either an
  open comic project or an open book, never both.
- The front end (`app/ui/src`): `Home`, `Editor` (thumbnails with stage dots,
  `PageCanvas` with page, mask and box layers, `RegionPanel`, `GlossaryPanel`),
  `StoryPanel`, `Settings` and `ProfileForm`. After an edit the editor re-runs the page at
  once if only inpainting or lettering are out of date; anything that needs OCR
  or the translator waits for the user.
