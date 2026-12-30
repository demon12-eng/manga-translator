# Changelog

## 0.1.6 (2026-12-30)

- **Export by chapter**: a series imported as one folder with a subfolder, CBZ,
  CBR, PDF or EPUB per chapter is exported the same way, as one folder of
  pictures or one file per chapter. It is on by default in the export window
  when the pages come from more than one chapter (`mtl export --by-chapter`).
  The results go into a new folder, so your original pages are not replaced.
- For projects made by an older version, **Find chapters…** in the export
  window looks the chapters up in the original folder. Nothing is translated
  again (`mtl chapters <project> --find <folder>`).
- A folder that holds only CBZ, CBR, PDF or EPUB files can be imported; each
  file is a chapter.
- **`mtl batch series.yaml`**: import, translate, check and export several
  series from one YAML file. `--example` writes one to start from,
  `--check` shows what would happen.
- `mtl story` has `--apply`, to use the recommended suggestions, and `--json`.
- An import of more than 5,000 pages is refused before anything is copied.
- A project opened with this version cannot be opened with 0.1.5 or older.

## 0.1.5 (2026-12-25)

- **Clean without translating**, for people who translate themselves. Turn off
  **Translate the text** when you create a project, or later in its profile.
  The app then finds, reads and erases the text and stops there; the button
  says **Clean all**, and no translation model is downloaded or used. Type a
  line in **Your text** and it is lettered into its bubble; lines you leave
  empty stay clean. On the command line: `mtl run <input> --clean-only`.
- **Export cleaned pages**: turn off **Lettering** in the export window to get
  the cleaned art without text, from translated projects too
  (`mtl export <project> --cleaned`).
- **Move the lettering**: on the **Translated** page, drag a box to move its
  text, and pull its corners to give the text more or less room. The text to
  read and erase stays where it was; to change that, use the **Original** page.
  **Back to automatic** undoes it for one line.
- Cleaner bubbles: where a bubble's outline or the art behind it reached into
  the box around the text, bits of the original letters could stay behind.
  Pages are cleaned again with **Translate all**, or when you edit them.
- Fixed: after a box had been moved, the page was no longer lettered again, so
  a new text size, font or colour seemed to do nothing. Every edit now shows
  at once.
- Fixed: lines in joined or overlapping bubbles and boxes were lettered over
  each other. Each now keeps to its own part.
- A typed text size is saved after a short pause, so "25" is not first tried
  as "2". A size too large for its space now says so.
- Pages lettered by an earlier version are lettered again when they are opened,
  or all at once with **Translate all**. Nothing is translated again.
- A project opened with this version cannot be opened with 0.1.4 or older.

## 0.1.4 (2026-12-24)

- **Story check (optional)**: Japanese often leaves out who is meant, and the
  translation then guesses ("his" for "her"). A second model can now read the
  story and look at every word that names a person; lines that may be about
  someone else are listed in the new **Story check** tab as a question, "Who is
  this about?", with the original, the reason, and up to four versions next to
  the line as it is now. One click chooses (an ordinary edit, with undo and new
  lettering). The few that are nearly certain are marked **Recommended** and can
  be used all at once. Nothing is changed by itself. Works for translations into
  English. Tested with Japanese comics; other languages and novels are
  experimental.
- **Who is who?** lists the characters with **He**, **She** and **Neither or
  unknown**: first those the model could only guess, then those a word in the
  text shows, with that line. A quick look there makes the suggestions better,
  but the check does not wait.
- The app asks once, after a translation, whether to always check; the choice
  is in Settings → **Story check**. It always runs on your computer. The model
  (Gemma 4 12B, 6.5 GB, Apache-2.0) is downloaded only if you agree; a profile
  can name another model or your own llama.cpp server instead. It takes 5 to
  10 minutes per 100 lines on a laptop graphics card with 8 GB.
- **Story notes**: characters can have a gender and a few words on who they
  are, and a project a summary and a synopsis (pasted or from a .txt file). The
  second model drafts what is missing and never replaces what you wrote.
  Pages already translated stay up to date.
- `mtl story <project>` runs the check from the command line.
- On laptops with both a built-in graphics chip and a graphics card, the app
  named the built-in chip and judged by its memory whether a model fits. It now
  goes by the card that does the work.
- **About** (Settings): version, links to the source code, releases, problem
  reports, privacy policy and licences, and what to expect: speed depends on
  your computer, and machine translations can be wrong.

## 0.1.3 (2026-12-21)

- **Scanned novels**: a book can now be made from page pictures (JPG, PNG,
  WebP, AVIF), a folder of them, a PDF or a CBZ/CBR, as well as from an EPUB
  of page pictures. The text is read with the comic reader for the book's
  language, vertical or horizontal, and put back together into chapters and
  paragraphs: running headers and page numbers are left out, furigana is
  skipped, colour and full-page pictures stay in the book as pictures, and a
  picture page between text starts a new chapter. About 6 seconds a page with
  a GPU; pages already read are kept, so a stopped import carries on where it
  left off. **Choose a folder…** is on the novel screen too.
- **Recent projects**: **Clear list** empties the list (after asking), and the
  × that appears on each entry when you point at it takes that one off. Only
  the list changes: the projects stay in their folders and **Open a project…**
  opens them again.

## 0.1.2 (2026-12-21)

- **Reader mode**: **Read** shows the pages full screen as a reader sees them,
  one page at a time or as one long scroll (the default for webtoons). Lettered
  pages are shown where they exist, the original otherwise, and the page's
  state is shown at the top. Arrow keys, `Space`, `Home`/`End` or a click on
  either side turn pages; `V` switches view, `F` full screen, `+`/`-` the
  scroll width, `Esc` returns to the editor at the page you reached.
- **Arrow keys in the editor**: `↑`/`↓` move through the page list, `←`/`→`
  follow the reading order (right-to-left manga: `←` is the next page). Arrows
  in a menu or text field are left alone. The page list scrolls to keep the
  page shown in view.

## 0.1.1 (2026-12-21)

- **Built with PLaMo**: the home screen says so next to the version, as the
  PLaMo Community License asks of products built with it.
- **Model downloads** show the model's licence link and say that downloading
  means agreeing to it.
- **Steam**: the Steam build installs Microsoft's WebView2 Runtime when the PC
  lacks it (`scripts\steam\stage.ps1`), as `setup.exe` already does. The
  Steam build is free, with an optional paid Supporter Pack of wallpapers.

## 0.1.0 (2026-12-21)

First release: Windows (portable zip and installer), Linux (AppImage, .deb)
and macOS (Apple Silicon .dmg, not signed by an Apple developer account).

### 2026-12-21: icon, Microsoft Store package, macOS fix

- **New icon**: a soft, cat-eared girl in lavender and pink, in every size
  (app, installer, zip, Linux and macOS packages, Store tiles), and beside the
  name on the home screen.
- **Microsoft Store package (MSIX)**: `scripts\msix.ps1`. The translation
  engine (llama-server) and the PDF reader (PDFium) come inside the package
  instead of being downloaded; the app uses them and won't delete them.
- **macOS**: the app failed to link (`___isPlatformVersionAtLeast`); it now
  links clang's runtime library, and needs macOS 13.4 or newer, as the
  bundled ONNX Runtime does.
- `mtl models list --json` prints one JSON object per model.
- The portable zip now stores folder names with `/`, as zip files must; the
  old one used `\`, which unzip tools outside Windows read as part of the name.
  The release workflow now attaches the zip itself and the Linux packages.

### 2026-12-21: page choice and slanted gutters

- **Pick several pages**: `Ctrl`+click adds or removes a page, `Shift`+click
  picks a run; **These N pages** acts on all of them.
- **Redo…** replaces *Redo from…*: choose a step for the page shown (or the
  picked pages) or for all pages, each named with what it also redoes
  ("Translation, then lettering"). All pages asks first.
- **Export some pages**: all pages, translated pages only, or numbers as in a
  print dialog (`2, 4, 6, 10-12`; the picked pages are filled in). Exported
  files keep their page numbers. Command line: `--pages`.
- **Reading order follows slanted gutters**: panels split by a slanted gutter
  (common in manga) were read as one panel, which could put a bubble from a
  tall right-hand panel after the panels to its left. Applies to pages
  detected from now on; existing pages keep their order unless detection is
  redone.

### 2026-12-21: novels, any language, several languages

- **Home screen** asks what to translate: manga and comics, or novels and
  light novels. The choice is remembered; dropping a file also picks it.
- **Novels and light novels**: import EPUB, DOCX, TXT, Markdown and HTML
  (with Japanese, Chinese and Korean text encodings); translate by chapter or
  the whole book with glossary and context; edit any paragraph; export to
  EPUB, DOCX, TXT, Markdown or HTML, optionally bilingual.
- **Any source and target language**: comics can now be read from Chinese
  (simplified and traditional), English, Korean, Spanish, French, German,
  Italian, Portuguese, Polish, Dutch, Indonesian, Russian and Ukrainian with
  PaddleOCR, besides Japanese with manga-ocr; 28 target languages. Novels
  accept any of them as source. A translation still in the source language is
  rejected and asked for again.
- **Several languages per project**: the top bar switches language; each keeps
  its own translations, lettered pages and glossary, while cleaning is shared.
  **Languages…** adds languages and translates the checked ones in turn.
  Export can write several languages at once (`dest/<lang>` or `name.<lang>.ext`).
- **Comic EPUB and e-reader export**: fixed-layout EPUB 3 with the right page
  direction; optional page size, greyscale and JPEG quality (`--fit`,
  `--grey`, `--quality` on the command line). Ideas taken from reCBZ, no code
  (it is GPL-3.0).

### 2026-12-21: Linux and macOS

- The app ends its translation servers when it exits, and the next start ends
  servers left behind by a crash (only if their process still runs the same
  program). Windows already did both through a job object.
- Linux key errors explain the `env:` and `file:` alternatives when no
  keychain service is running.
- Packages: AppImage and `.deb` on Linux, `.dmg` on macOS (ad-hoc signed);
  CI tests on Ubuntu 24.04 and macOS 15 as well as Windows. Linux needs
  glibc 2.38 or newer: the prebuilt ONNX Runtime does not link on Ubuntu 22.04.

### 2026-12-21: release build

- `scripts/release.ps1` builds a portable zip and an installer. Both carry
  Microsoft's C++ runtime and DirectML next to the exe, so the app starts on a
  PC without the Visual C++ Redistributable; each DLL's Microsoft signature is
  checked first. The installer now also carries `DirectML.dll` and `mtl.exe`.
- GitHub Actions: **CI** tests and builds every push; **Release** builds the
  zip and installer (and a draft release for `v*` tags). Actions are pinned to
  commits, and `rust-toolchain.toml` pins Rust 1.100.1.
- The installer names a publisher and describes the app.

### 2026-12-20: EPUB import

- Comic EPUBs are imported like CBZ files. Pages follow the book's reading
  order (its spine), taking the pictures each page shows (`<img>` or SVG
  `<image>`); repeated pictures, web links and pictures not on any page are
  left out.
- A book without a readable index falls back to file name order, with a
  warning. Text-only books and books with DRM are refused with a plain message.

### 2026-12-20: fixes from a first real book, own model files

- Columns of one block of text, boxed separately by the detector, are joined
  before reading: lettered apart, the English read in the wrong order and was
  translated in pieces.
- Long horizontal lines are read in pieces; squeezed into the reader's square
  input they came out as nonsense.
- Short kana lettered at dialogue size is speech, not a sound effect.
- Only an exclamation, or lettering nearly twice the usual size, gets the shout
  font; larger lettering alone keeps its size but not the font.
- A word after an ellipsis or quote can be split at a syllable again.
- Erasing takes each mark whole or leaves it: a neighbouring note that pokes
  into a text box is no longer half erased.
- PDF export keeps the source PDF's page size; pages from pictures are B5
  wide. They used to be about 27 inches wide.
- Settings can use your own GGUF file with the bundled server, and choose the
  prompt format for models the app does not know.
- Detect, OCR, inpaint and typeset results from earlier versions are redone.

### 2026-12-20: box font

- New profile setting `box_font` for text outside speech bubbles: narration
  boxes, side text and notes beside sound effects. Empty means the dialogue
  font, which is the default, so existing pages look the same.

### 2026-12-20: lettering rules

- Line breaks prefer the ends of sentences and clauses and avoid ending a line
  on an article, preposition or "I".
- Long words may be split at a syllable (TeX patterns, via `hypher`) when that
  avoids a stranded word or very small text; names and contractions never are.
- Shouts lettered large in the original get the new shout font and a larger
  size; small asides stay small. Sizes are measured from the text mask.
- New profile settings `shout_font` and `sfx_font`, also in the desktop app.
- A tilde never starts a line; ♥ ☆ ♪ and other symbols the font lacks come from
  the bundled Japanese font.
- The translation prompt covers sentences split across bubbles, punctuation,
  puns, katakana and loanwords.
- Typeset results from earlier versions are marked out of date.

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
