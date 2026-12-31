# Context

Working notes for whoever picks this project up next, person or AI. Update
this file with every push.

## Where things stand (2026-12-24)

| Part | State |
| --- | --- |
| Core pipeline (`crates/core`) | Done: project database with migrations and undo, import, all five stages, runner with invalidation, export. |
| Backends (`crates/backends`) | Done: ONNX Runtime (DirectML, CUDA, CoreML, CPU), llama-server lifecycle, OpenAI-compatible, Anthropic and Gemini clients, NetGate, keychain. |
| Typesetting (`crates/typeset`) | Done: bubble-shaped layout, breaks where a reader pauses, syllable hyphenation as a last resort, kinsoku, vertical CJK, outlines, crossbar-I rule, shout and aside sizes taken from the original lettering. Rules and their sources: [docs/LETTERING.md](docs/LETTERING.md). |
| Models and registry (`crates/models`) | Done: pinned registry, downloader, hash and structure checks. |
| CLI (`mtl`) | Done. |
| Desktop app (`app/`) | Done: home, editor (canvas, regions, mask painting, undo), glossary and characters, settings (profiles, keys, models), export. Portable zip and NSIS installer from `scripts/release.ps1`. |
| macOS and Linux | Packaging and CI builds, server cleanup, keychain message. Built and tested only in GitHub Actions; the apps have not been opened on either system. |
| Languages | Comics from 15 source languages (manga-ocr for Japanese, PaddleOCR for the rest), 28 targets; several languages per project. |
| Novels | Book projects (`crates/core/src/novel`), `NovelEditor.tsx`, import EPUB/DOCX/TXT/MD/HTML and scanned pages (`novel/scan.rs`: page layout, columns, paragraph rebuilding; `Engine::read_scans`), export EPUB/DOCX/TXT/MD/HTML. |
| Story check | Optional second model that finds lines about the wrong person (`crates/core/src/story*`, `StoryPanel.tsx`, `mtl story`). English targets only. The method was tuned and tested in scripts with the real model on Japanese comics (final test: four unseen, made-up chapters, 207 lines, genders confirmed; 21 of 29 wrong lines listed, 18 of them right at once, 8 of 8 recommended right, 6 of 27 listed lines were fine); the app itself then ran it with the real model on two real chapters, see below. |

### Verified on the development machine

Windows 11, Ryzen 9 5950X, 64 GB, Radeon RX 6900 XT (DirectML for ONNX, Vulkan
for llama.cpp).

- `cargo test --workspace`: 73 tests pass.
- Two test pages (Pepper&Carrot by David Revoy, CC BY 4.0, relettered in
  Japanese, plus a synthetic black-and-white page) translated end to end:
  - "Local, 8 GB GPU" (PLaMo 8B): 45 s for both pages including model loading.
  - "Local, CPU only" (Hy-MT2 1.8B): 51 s. Lower quality, as expected.
- Sound effects with the *replace* policy, CBZ and PDF export and re-import,
  `--from` re-runs.
- `mtl models download` for llama-server and PDFium, and `mtl models verify`
  for all eight installed entries.
- Desktop app, driven through WebView2 remote debugging with screenshots:
  creating and opening a project, Translate all (both pages, about 50 s),
  editing a translation (the page is re-lettered by itself), undo and redo of
  text, box and mask edits (the mask comes back byte for byte), drawing and
  deleting boxes, a glossary term marking only the page that uses it, export to
  CBZ, and every settings tab. The picture protocol refuses `..`, other folders
  and other file types.
- Lettering changes (docs/LETTERING.md), checked on the two test pages (no
  change where none was due) and on a third synthetic page with a shout lettered
  twice the usual size and a small aside: the shout came out large in the shout
  font, the aside stayed small, and lines broke at commas and phrase ends.
- Release zip (`scripts/release.ps1`): unpacked and started, the window shows
  the home screen, and the C++ runtime and DirectML DLLs load from the app's
  own folder, not from Windows. The NSIS files the Tauri CLI downloads passed
  the hash check built into the CLI.
- Not tried in the app: the native file dialogs and drag and drop (they cannot
  be driven remotely; the commands behind them were called directly), model
  download from the Models tab, saving an API key.

- On Windows: 91 tests pass, including the PaddleOCR
  readers on lettered sample lines (`MT_MODELS` set): English, Spanish,
  German, Korean and Chinese read back exactly; Russian 0.94 (a stray mark
  from the Ё dots). Novel import and export of every format read back by the
  app's own reader; novel translation against a stand-in OpenAI-compatible
  server, including paragraphs a reply leaves out. The built interface was
  clicked through in a browser with stand-in replies for the app's commands:
  home screen choice, new book, novel editor, translate with progress,
  Languages dialog, export with several languages and bilingual.

- Story check in a GitHub build just before 0.1.4, on a Windows laptop with an RTX 4060 (8 GB)
  and 16 GB of memory, through `mtl`: a 26-page Japanese chapter (131 lines)
  was read, translated and lettered in under 5 minutes, and checked in 6. Six
  of seven lines about the wrong person were listed (the seventh leaves the
  person out in English too, "Take care of it" for "I'll treasure it") and
  nothing else; both recommended ones were right. That chapter was also used while the method was
  being developed, so the unseen test above is the fair measure.
  A second chapter (22 pages, 88 lines): 7 lines listed, 3 of them real
  mistakes with the right fix, 4 that were fine, none recommended, and one known
  mistake missed. The check was killed after 2 of 16 pages: the model server
  ended with it, the next run did the other 14, and a third had nothing to do.
- One comparison with a cloud model (same chapter, text only): Claude Opus 5.6
  got all seven right in one pass, 33,230 tokens in and 2,584 out,
  $0.18, 23 seconds.

### Not verified yet

- **Story check**: novels and languages other than Japanese; long books (the
  notes' reply is limited to 1,800 tokens, so a large cast may not fit); and
  the check started from the app's window with the real model (the command line
  was used on the test laptop, the window with stand-in data).
- Local release builds (`scripts/release.ps1`) rewrite the user-profile path to
  `~` in compiler output and stop if a user path is still in an exe; builds
  from before 0.1.3's rebuild (Steam 0.1.1-0.1.3, Store 0.1.0) contained the
  Windows user name in error-message paths. GitHub's builds never did.
- Scanned novels were checked on 17 pages of a real Japanese light novel
  (vertical, with furigana): paragraphs and dialogue come out right, a few
  characters per page are misread (typical: 坐→生, こ doubled). A 4-page
  folder was imported and translated with PLaMo 8B in the real app.
  Horizontal scans and non-Japanese scans are only covered by drawn test
  pages.
- The language switching in the real
  desktop app with a real model; real-world EPUB, DOCX and TXT novels;
  PaddleOCR on real comic pages (only lettered sample lines were tried).
- Vietnamese, Thai, Arabic and Hindi pages cannot be read (no reader in the
  registry); they work as targets and as novel sources.
- Korean and Chinese lettering on Linux needs system CJK fonts
  (`fonts-noto-cjk`); only Noto Sans JP is bundled.
- Word export carries no pictures.
- Slanted-gutter reading order: tested on a drawn layout (the standard manga
  reading guide: tall right panel, two stacked, a row of two, one wide), not
  yet on real pages.

- Cloud backends (Anthropic, Gemini, OpenAI-compatible): no API key was used.
  The request formats follow the providers' current documentation and have unit tests.
- CBR files containing images: the RAR reader was only tried on archives without pictures.
- EPUBs from real shops: the reader was tried on books built in the tests, not on a bought book.
- AVIF import: decoder written, no AVIF file tried.
- CUDA and CoreML execution providers, macOS and Linux builds.
- `suggest_terms` and `retranslate`: they compile and share code with the
  tested paths, but were not run against a model.

## Decisions and deviations from the design

- **Licence clean-up.** comic-text-detector weights are GPL-3.0 at the source
  (their download page says Apache-2.0); the app downloads them on request and
  never bundles them. AVIF uses `rav1d` + `avif-parse` instead of an AGPL decoder.
- **Typeset font.** Komika is not redistributable, so Comic Neue (OFL) is the
  default. Bangers is the default for shouts and replaced sound effects. The
  lettering guide in docs/LETTERING.md warns against Comic Sans-like fonts;
  users who own a lettering font can add it to `~/.manga-translator/fonts`.
- **Stage versions.** `VERSIONS` in `core/src/runner.rs` is part of every
  stage's input hash. Raise a stage's number when its code changes what it
  produces (typeset is at 2), so saved results go stale.
- **Prompt fingerprint.** Only the templates a prompt style uses are hashed, so
  editing the JSON prompt does not mark PLaMo translations stale.
- **Sound effects.** *Replace* is automatic, not manual as the design planned.
  *Annotate* puts a small note next to the effect, inside its panel.
- **Profile storage.** A project keeps a full copy of its profile in its
  database instead of a name plus overrides. Editing a saved profile therefore
  does not change existing projects.
- **Invalidation.** Inpainting depends on which regions are erased and on the
  mask, not on their text. Context from earlier pages is not part of the
  translation hash, so fixing one page does not redo the chapter. Glossary
  changes mark only pages that contain the term.
- **Story check.** Asking a model to review the English did not work, and a
  blind second translation compared by its pronouns flagged too much. What
  works: open every word that names a person, let the model fill it in from the
  original twice, and let it judge the versions side by side twice. Its answer
  on he or she is only as good as the notes, so a gender is a guess until a word
  in the text or the user settles it, and the word is shown with its line
  because it can be about someone else (it was, once, in the final test). Most
  lines are only worth a look, so the list asks a question instead of
  correcting. Recommended is rare on purpose. Replies are kept, so confirming a guess needs no model. Drafted names are not
  forced on PLaMo or Hy-MT2 and are not part of the translate hash.
- **Edits.** Regions the user drew, moved, skipped or restyled survive a new
  detection; new detections that overlap them are dropped.
- **Text size.** Print sizes assume a 182 mm (516 pt) page width. Dialogue on a
  page is capped at 1.2× the median size, so short lines do not shout.
- **Anthropic.** Current models reject `temperature`, so it is not sent.
  Structured output uses `output_config.format`.
- **Other source languages.** PaddleOCR text readers instead of the design's
  Baberu OCR: Apache-2.0, small ONNX files, official releases. Line cutting is
  ours, since the PaddleOCR text detector would duplicate ours.
- **reCBZ** (GPL-3.0) was reviewed: its EPUB and e-reader ideas were added,
  no code was taken. Its other features (format conversion, page
  repacking) the app already has.
- **Reading order version.** The slanted-gutter change did not raise the
  detect stage's version, so existing projects are not re-detected (and
  re-translated) by it.
- **Not in v1:** cloud OCR cloud OCR and
  inpainting, Gemma 4 31B and Index-Translate in the registry (not yet checked).
- **Cleaning without translating** (0.1.5) is a switch in the profile
  (`translate.enabled`), on by default and offered for each new project. Text
  is still read, since only boxes with text in them are erased.
- **Plain bubbles** are judged by a band around the letters, not the whole box
  (0.1.5): the box often holds outline and art, and LaMa left ghosts of the
  letters. Checked on two chapters: 38 of 216 boxes changed, all for the better.
- **Chapters** (0.1.6) are a label on each page (`page.chapter`), not a table: a
  project is still one list of pages. Export by chapter always writes into a
  folder of its own, since chapter folders beside the input could replace the
  original pages.
- **Batch files** (0.1.6, `crates/cli/src/batch.rs`) are read by `serde-saphyr`;
  `serde_yaml_ng` was left out because it rests on the unmaintained
  `unsafe-libyaml`. Unknown settings are errors.
- **Data folder.** `~/.manga-translator` (override with `MTL_HOME`): models,
  profiles, prompt overrides, extra fonts, keys file only if chosen.

## Next steps

1. Run the installer on a clean Windows (Windows Sandbox or another PC) and
   check install, Start menu entry and uninstall. Code signing, to avoid the
   SmartScreen warning.
2. Test with a real API key (the user enters it), a CBR with pages, an AVIF file.
3. Release builds for Linux and macOS; installer.
4. Add more models to the registry after the same audit as the others.

## Release and branches

- `main` is the release line: it must always build and pass CI on Windows,
  macOS and Linux. Larger work goes on a branch first (`linux-macos` was
  merged for 0.1.0).
- Releases: push a `v*` tag; the **Release** workflow builds every package
  and makes a draft release, which the owner publishes.
- Steam: app 4994900 (a reused draft, now Free to Play), Windows depot
  4994901, Supporter Pack DLC 5937110 (US$2.99). Store page, trailer, depots,
  WebView2 install step (`scripts/steam/stage.ps1`) and release date
  (28 Jan 2027) are set; in Valve's review. 0.1.5 went live on `default` on
  2026-12-25; 0.1.6 (build 27801983) was uploaded on 2026-12-30 to replace it.
  See `docs/STEAM.md` and `scripts/steam/app_build_4994900.vdf`.
- Microsoft Store: the owner has a Partner Center account and a reserved app
  name. `scripts\msix.ps1` builds the MSIX (llama-server and PDFium bundled
  inside it under `runtimes\`); see `docs/MSIX.md`. Store name *Ori's Manga
  Translator*, ID 9N5NH7LD0DCW, publisher *Orian Apps*; live since
  2026-12-22 (0.1.3); 0.1.5 live since 2026-12-25; 0.1.6 sent for
  certification on 2026-12-30.
- The repository is public (since 2026-12-21). History was rewritten so every
  commit is by `demon12-eng` with the GitHub noreply email; commit as that.
- App icon: a cat-eared girl drawn as SVG (`assets/icon/icon.svg`). Every size
  in `app/src-tauri/icons` is made from it with `npx tauri icon` (render the
  SVG to a 1024 px PNG first); the MSIX tiles come from `icons/icon.png`.

## Conventions

- One heavy model in memory at a time; a stage loads its model once per run.
- A migration never changes once released. The story tables are shared by
  `project.db` and `novel.db` (`story_tables!`); later changes need a new number
  in both.
- All HTTP goes through `mt_backends::netgate::NetGate`. Never build another client.
- Every downloaded file must have a pinned URL and SHA-256 in the registry, and
  must pass `mt_models::inspect` (ONNX and GGUF only, no pickle).
- Rust: edition 2021, `rustfmt.toml` (width 115). Tests live next to the code.
- Region boxes are `[x, y, width, height]` in page pixels, everywhere.
- npm: exact versions, no install scripts (`app/.npmrc`); audit the lock file
  before `npm ci`.
- The app's front end talks to Rust only through the commands in
  `app/src-tauri/src/lib.rs` and reads pictures only through `mtl://`.
