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

Migration 7 adds `page.chapter`: the folder (below the input) or file a page was
imported from. It is a label from the user's files, not a safe path;
`export::chapter_path` makes one.

Migration 6 adds `region_text.frame` and `lang_text.frame`: the box around each
line's finished lettering, which the editor shows on the translated page.
Moving it sets `style.place`, which only the typeset step uses; `region.bbox`
stays the text to read and erase. After an edit the app runs with
`letter_only`: clean and letter with the text as it is, even where it is due to
be read or translated again.

With `translate.enabled = false` in the profile, the translate step is left out
and typesetting needs only the cleaned page (`Stage::needs`): lines typed by
hand are lettered, the others stay empty instead of showing the original. So
`output/` is the finished page either way. Novels always have it on.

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
   `Session` as the translator, under the same `busy` lock, so the translator's
   server is already closed. Only the bundled server or a llama.cpp server on
   this computer will do: the requests need a grammar and token probabilities.
   A server without them stops the check with a message
   (`BackendError::Unsupported`); nothing is guessed. All requests are made at
   temperature 0 with thinking off.
2. `notes.rs`: if notes were never drafted, the model reads the whole text, at
   most 5,500 characters at a time with the notes so far, and returns the
   characters and a summary. A second question asks for proof of each
   character's gender. A gender is **settled** if a quoted word that shows it
   really is in the text (Japanese only) or in the synopsis, or if the user
   chose it; otherwise it is stored as a guess. `merge` fills only empty or
   earlier drafted fields and marks them as drafted; editing removes the mark.
3. `words.rs`: `mask` opens every word of a translated line that names a person
   (pronouns, sir/ma'am, master/mistress, fiancé/fiancée, Mr./Ms.), except in
   phrases such as "thank you" or "it is late".
4. `check.rs`: for each unit the model completes the opened lines from the
   original, up to 25 a request, twice; the second time the options are listed
   in reverse. The grammar allows nothing but the options, so it is never told
   what stood there. How likely each choice was comes from the token
   probabilities.
5. `verdict.rs`: `doubtful` picks the words worth a second look. For those the
   model sees the line once per person, judges twice in opposite order and names
   the character meant; if that character's gender is settled, it decides
   between he and she. `verdict` turns the four votes into recommend, check
   (listed, not recommended) or dismissed (not shown). Recommended takes four
   votes for the same third person, whom the judge named twice and whose gender
   is settled, or four for a thing. `line_status` recommends a line only if all
   its words are.
6. The model corrects the grammar around the swapped words; if it changes more
   than that, the swap is used. For the other versions, and for that swap,
   `grammar.rs` makes the verb fit ("he have" to "he has"); a version it is not
   sure about is left out.

| Table | Holds |
| --- | --- |
| `person` | Gender, its proof, who someone is and how they talk, for the whole book. Names and voices stay per language |
| `story_reply` | Every reply, by a hash of the request, so nothing is asked twice |
| `story_check` | Per unit and language: hashes of its inputs, whether he or she mattered there, and the lines as they were checked |
| `suggestion` | Per line and language: the suggestion, other versions, the reason, the text and original it was made for, and whether it is open, kept or used |

The notes are in `setting` under `story`. A unit is due when its original text
or its neighbours', the notes, a prompt or the model changed, or when a line has
a new translation. The genders are hashed apart: a change makes only units due
where he or she (or a title) occurs or was chosen. `Engine::refresh_story`
applies such a change at once where the kept replies are enough, which is always
so when a guess is confirmed. A suggestion is shown only while its line reads as
it did when it was made and was not typed by the user.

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
