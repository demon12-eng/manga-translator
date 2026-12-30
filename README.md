# Manga Translator

A free, open-source program that translates manga, comics and novels on your
own computer. It is called **Ori's Manga Translator** in the Microsoft Store.

- **Comics:** it finds the text, reads it, translates it, erases it and letters
  the translation back in.
- **Novels:** it translates the book paragraph by paragraph and writes it out as
  an e-book or document.
- **Private:** with a local profile, no page, text or picture leaves your
  computer. With a cloud profile, only the translation step talks to a
  provider, using your own API key.

> **Status: early development (v0.1).** Windows is the tested system. The Linux
> and macOS versions are built and pass the automated tests, but have had no
> hands-on testing yet. What changed: [CHANGELOG.md](CHANGELOG.md).

**On this page:** [Download](#download) ·
[First translation](#your-first-translation) ·
[Cost and speed](#local-or-cloud-cost-speed-and-accuracy) ·
[Using the app](#using-the-app) ·
[Where models are stored](#where-models-are-stored) ·
[Command line](#command-line) ·
[Building from source](#building-from-source)

## Download

| System | Get it | Notes |
| --- | --- | --- |
| Windows, easiest | [Microsoft Store](https://apps.microsoft.com/detail/9N5NH7LD0DCW) | Signed by Microsoft and updates itself. New versions can arrive a few days after GitHub. |
| Windows, installer | [`…-windows-x64-setup.exe`](https://github.com/demon12-eng/manga-translator/releases/latest) | Adds a Start menu entry. Needs no administrator rights. |
| Windows, portable | [`…-windows-x64.zip`](https://github.com/demon12-eng/manga-translator/releases/latest) | Unzip it anywhere and run `Manga Translator.exe`. Also has the `mtl` command line. |
| Linux (x86-64) | [`….AppImage` or `….deb`](https://github.com/demon12-eng/manga-translator/releases/latest) | Ubuntu 24.04, Debian 13, Fedora 40 or newer. |
| macOS (Apple Silicon) | [`…_aarch64.dmg`](https://github.com/demon12-eng/manga-translator/releases/latest) | macOS 13.4 or newer. |

The files on GitHub are not signed with a paid certificate, so your system may
warn you the first time:

- **Windows:** click **More info**, then **Run anyway**.
- **macOS:** try to open the app once, then go to **System Settings → Privacy &
  Security**, scroll down to **Security** and click **Open Anyway**.

**What your computer needs:** about 7 GB of graphics or main memory for the
default translation model, or about 2.5 GB for the smaller one, which runs
without a graphics card ([Profiles](#profiles)). Allow about 6 GB of disk space
for the default models.

## Your first translation

1. Open the app, choose **Manga and comics**, and drop your pages, a folder, a
   PDF or a CBZ/CBR/EPUB on the home screen.
2. Pick a profile. **Local, 8 GB GPU** is a good start; choose **Local, CPU
   only** on a computer without a graphics card.
3. Press **Translate all**. The first time, the app names the models that are
   missing and offers to open **Settings → Models**. Click **Download** next to
   each of them; it shows the size, source and licence first. Then go back and
   press **Translate all** again. After that, local profiles work offline.
4. Look through the pages and fix what you like, then **Export**.

## How it works

| Step | What happens | Runs on |
| --- | --- | --- |
| Import | JPG, PNG, WebP, AVIF, PDF, CBZ/ZIP, CBR, EPUB or a folder. Optional denoise, descreen, upscale and webtoon slicing. | This computer |
| Detect | Finds speech bubbles, text in bubbles and free text, plus a pixel mask of the lettering. Panels are found to set the reading order. | ONNX Runtime (GPU or CPU) |
| OCR | Japanese with manga-ocr (vertical or horizontal; short kana-only free text is tagged as a sound effect). Chinese, English, Korean, Spanish, French, German, Italian, Portuguese, Polish, Dutch, Indonesian, Russian and Ukrainian with PaddleOCR. | ONNX Runtime |
| Translate | One request per page with the glossary, character sheet and the previous page as context. | Bundled llama.cpp server with a listed model or your own GGUF file, or your own Ollama / LM Studio / OpenAI-compatible server, Anthropic or Gemini |
| Inpaint | Flat fill on plain bubbles, LaMa where text sits on art or screentone. | ONNX Runtime |
| Typeset | Fits the text to the bubble's real outline, with line breaks where a reader pauses, shouts lettered large where the original is, and vertical text for Japanese or Chinese. See [docs/LETTERING.md](docs/LETTERING.md). | This computer |

Every step saves its result in the project folder with a hash of its inputs, so
a run can be stopped and continued, and an edit redoes only what depends on it.

## Local or cloud: cost, speed and accuracy

The translation step can run on your own computer for free, or use a cloud model
with your own API key. This is the same Japanese chapter (26 pages, 131 lines of
text) translated into English three ways, measured on 24 December 2026:

| | Local: PLaMo 8B | Local: PLaMo 8B + [Story check](#story-check) | Cloud: Claude Opus 5.6 |
| --- | --- | --- | --- |
| **Cost** | Free (under $0.01 of electricity) | Free (under $0.01 of electricity) | **$0.18** |
| **Time** | 1 min | 7 min | **23 s** |
| **Tokens read** | 30,129 | 87,112 | 33,230 |
| **Tokens written** | 1,153 | 6,041 | 2,584 |
| **Lines about the right person** | 95% (124 of 131) | 98% (129 of 131), after picking from the suggestions | 100% (131 of 131) |
| **Text leaves your computer** | No | No | Yes, the recognised text (no pictures) |

**For 100 chapters** of that size (26 pages each, 2,600 pages in all):

| | Local: PLaMo 8B | Local: PLaMo 8B + Story check | Cloud: Claude Opus 5.6 |
| --- | --- | --- | --- |
| **Cost** | About $0.04 of electricity | About $0.30 of electricity | **About $18** |
| **Time** | About 1 h 40 min | About 11 h 30 min | **About 40 min** |

> **In short:** on a laptop with an RTX 4060 (8 GB) and 16 GB of memory, Opus 5.6
> costs about 60 times as much as local translation with Story check, and is
> about 18 times faster. Against local translation alone it is about 2.6 times
> faster and costs several hundred times as much, because local costs almost
> nothing.

**Read these numbers with care:**

- **One chapter, one run each.** Other books, languages and computers will
  differ. A slower graphics card, or none, makes the local columns much slower.
- **"Accuracy" here means one thing only:** whether each line is about the right
  person ("his" or "her", "I" or "they"), a common mistake from Japanese.
  It is not a score for style, names or overall quality. No professional
  translator took part: Claude Opus 5.6, one of the models compared, compared
  the lines with the original, so its own score may be flattering.
- **This chapter was also used while Story check was being developed**, which
  helps its score. On four unseen, deliberately tricky test chapters (207
  lines), PLaMo alone had 86% of lines about the right person, and 95% after
  taking Story check's first suggestions with the cast list confirmed. Opus was not
  run on those.
- **Only the translation step is counted.** Finding, reading, cleaning and
  lettering the text always run on your computer; for this chapter they added
  about a minute. The models' one-time downloads (4.9 GB for PLaMo and
  6.5 GB for Story check's Gemma) are not counted either.
- **Prices change.** The cloud cost uses Anthropic's price on that day ($4 per
  million tokens read, $20 per million written). Electricity is an estimate: 150 W
  for the whole laptop at $0.17 per kWh.

To use Opus, copy the *Cloud translation* profile and set its translation model to
`claude-opus-5-6`; the profile comes with Claude Sonnet 5.5.

## Using the app

In the editor you can:

- move between pages with the arrow keys: `↑` `↓` go up and down the page
  list, and `←` `→` follow the reading order (in a right-to-left manga, `←` is
  the next page);
- **Read** the pages full screen, as a reader sees them: one page at a time, or
  one under another (**Scroll view**, the default for webtoons). Arrow keys,
  `Space` or a click on either side turn pages; `V` switches view, `F` full
  screen, `Esc` goes back to the editor at the page you reached;
- only clean the pages, if you translate yourself: turn off **Translate the
  text** when creating the project or in its profile. No translation model is
  needed; type your own lines to have them lettered, or export the clean pages;
- pick several pages with `Ctrl`+click (or a run of pages with `Shift`+click)
  and translate or redo just those;
- stop at any time, or close the app, and continue later: **Translate all**
  does only what is not done yet;
- **Redo…** one step (detection, reading, translation, cleaning or lettering)
  for the page shown, the picked pages or all pages. Steps that use its result
  are redone too; your own edits are kept;
- switch between the original, cleaned and translated page;
- fix the Japanese or the translation of any bubble (the page is re-lettered at once);
- on the **Translated** page, drag a box to move its lettering or pull its corners to resize
  it; on the **Original** page, move, resize, draw (`R`) or delete the boxes of text to read
  and erase; drag rows to change the reading order;
- paint (`B`) or erase (`E`) the lettering mask where the cleaner missed text or took too much;
- change a bubble's font, size, alignment or colour, or ask for a new translation;
- keep a glossary and character sheet, with suggestions from the model;
- check the story: a second model looks for lines that may be about someone else
  ("his" for "her") and lists them for you to choose. Optional, English
  translations only, with its own download (6.5 GB); see [Story check](#story-check);
- undo and redo every edit (`Ctrl+Z`, `Ctrl+Y`);
- translate the same pages into several languages: the language menu in the top
  bar switches between them, and **Languages…** adds one and translates it
  (cleaning is shared, so only translation and lettering run again);
- import a whole series at once: a folder with one subfolder, CBZ or PDF per
  chapter. **Export** then writes one folder or file per chapter again;
- export to CBZ, PDF, a fixed-layout EPUB, a folder of pictures or the script,
  one language or several at once, optionally resized and in greyscale for an
  e-reader, with or without the lettering; all pages, only the translated ones, or pages typed as in a print
  dialog (`2, 4, 6, 10-12`).

### Story check

Japanese often leaves out who acts and who is meant, so a translation has to
guess. After **Translate all** the app asks once whether to check this; change
the answer in Settings → **Story check**, or run it any time from the
**Story check** tab.

- It runs on your computer only, in 5 to 10 minutes per 100 lines on a laptop
  graphics card with 8 GB. The translation model is closed first; only one model
  is in memory at a time. **Stop** keeps what is done.
- On the first run the second model reads the text and writes story notes: a
  summary, and who the characters are. Correct them, or paste a synopsis, for
  better results. What you write is never replaced.
- **Who is who?** lists the characters with **He**, **She** and **Neither or
  unknown**. Some are only a guess; for the others it shows the word in the text
  that says so and its line, because that word can be about someone else.
- Then every word of the translation that names a person ("my", "he", "her",
  "sir") is filled in again from the original, without telling the model what
  stood there. Where it comes to someone else, it compares the versions and
  gives a reason. Only what changed is asked about next time.
- Each line in the list asks "Who is this about?". Click a version, or press
  `1` to `4`; `K` keeps the line as it is, `E` lets you write it yourself, and
  `↑`/`↓` move. A choice is an ordinary edit (`Ctrl+Z` undoes it in a comic).
  Lines you typed yourself are never checked.
- Most lines are open questions. **Recommended** is only for he, she or it, when
  every answer agreed and it is settled who that person is.

The list is a hint, not a verdict: some of the lines on it are fine as they are,
and mistakes in lines without such a word are not found. In a small test with
four made-up Japanese comic chapters it had not seen before (207 lines,
translated into English by PLaMo 3 Translate 8B, genders confirmed by the user):

| | |
| --- | --- |
| Lines about the wrong person that it listed | 21 of 29 |
| Of those, right with the first version offered | 18 of 21 |
| **Recommended** changes that were right | 8 of 8 |
| Listed lines that were already fine | 6 of 27 |

Results vary with the story and the translation. Novels and other languages are
experimental.

### Novels and light novels

On the home screen, choose **Novels and light novels**, then drop an EPUB, Word
(`.docx`), text, Markdown or HTML file, or scanned pages: pictures, a folder
of them, a PDF or a CBZ (**Choose a folder…** picks a folder). Scanned pages are
read with the comic text reader for the book's language and rebuilt into
chapters and paragraphs; picture pages stay in the book as pictures. Reading
takes about 6 seconds a page with a GPU, and pages already read are kept, so a
stopped import carries on where it left off. Text files in Japanese, Chinese or
Korean encodings (Shift_JIS, GB18030, Big5, EUC-KR) are recognised. The book is
split into chapters and paragraphs; **Translate all** sends a few dozen
paragraphs at a time with the glossary and the paragraphs before them as
context. Each paragraph shows the original beside the translation, which you
can edit (edited paragraphs are never overwritten). Like comics, a book can hold
several languages. Export writes EPUB, Word, plain text, Markdown or a single
web page, optionally bilingual (each paragraph in the original, then its
translation). Paragraphs not yet translated are kept in the original. Books
with DRM cannot be read.

### Where models are stored

**Settings → Models** lists every model with its size, source and licence, and
is where you download, check or delete them. They all go into one folder in your
user folder, shared by all projects and by every copy of the app on the computer:

| System | Folder |
| --- | --- |
| Windows | `%USERPROFILE%\.manga-translator\models` |
| Linux, macOS | `~/.manga-translator/models` |

Each model has its own folder there, named after its ID (for example
`gemma-4-12b-it-qat-q4_0`). To free the space, use **Delete** in
**Settings → Models**. To keep everything on another drive, set the environment
variable `MTL_HOME` to a folder of your choice before starting the app. Models,
settings, your own profiles and the recent list are then read from there;
existing files are not moved for you.

**Already have the model file?** The app only looks in its own folder, so a copy
that another program downloaded still shows **Download**. There are two ways to
use it without downloading it again:

- **Point a profile at it.** Under **Model**, for translation or for the story
  check, choose **Your own model file (.gguf)…**. The file stays where it is, so
  don't move or rename it afterwards. **Settings → Models** goes on showing
  **Download**, which you can ignore.
- **Copy it into the app's folder.** Put the file in that model's folder under
  its original name, then click **Download**. The app finds the file, checks it
  and marks the model as installed. This works only for exactly the file in
  [registry/models.toml](registry/models.toml); any other is deleted, or
  replaced by a download.

**Your other files.** The folder above `models` (`.manga-translator`) also holds
your settings (`settings.json`), your own profiles and the list of recent
projects (`recent.json`; **Clear list** on the home screen empties it, and the ×
on an entry removes that one). Projects are saved where you chose when you
created them. API keys are not in this folder: they are in the system keychain.

## Profiles

A profile is a set of choices: which models to use, the languages and the
lettering. Copy and change them in **Settings → Profiles**. Three come with the
app:

| Profile | Translation model | Needs |
| --- | --- | --- |
| Local, 8 GB GPU | PLaMo 3 Translate 8B | About 7 GB of GPU or main memory |
| Local, CPU only | Hy-MT2 1.8B | About 2.5 GB of main memory, no GPU |
| Cloud translation, rest local | Claude Sonnet 5.5 (your key) | An Anthropic API key |

Your own profiles are TOML files in `~/.manga-translator/profiles/`. A profile
with `local_only = true` cannot name a remote backend.

## Command line

`mtl` does the same work without a window. It comes in the Windows zip as
`mtl.exe`; for the other systems, [build it](#building-from-source).

```powershell
.\mtl.exe run "D:\Manga\Chapter 01.cbz" --profile "Local, 8 GB GPU" --export cbz
```

The first run lists the models the profile needs (name, size, host, licence)
and asks before downloading them. Each file is checked against the SHA-256
pinned in [registry/models.toml](registry/models.toml).

Other commands:

| Command | Does |
| --- | --- |
| `mtl status <project>` | Which stage is done, out of date or failed for each page, and what needs a look |
| `mtl run <input> --clean-only` | Only find, read and erase the text (`--translate` turns translation on again) |
| `mtl run <project> --from translate` | Redo translation and what follows |
| `mtl export <project> -f pdf` | `png`, `jpg`, `webp`, `cbz`, `pdf`, `epub`, or the script as `json` / `txt`. `--fit 1264x1680 --grey --quality 85` sizes pages for an e-reader; `--pages translated` or `--pages "2,4,10-12"` exports some pages, `--cleaned` leaves out the lettering, `--by-chapter` writes one folder or file per chapter |
| `mtl chapters <project>` | List the chapters pages came from. `--find <folder>` looks them up for a project made before 0.1.6 |
| `mtl batch <file.yaml>` | Do several series in one go ([below](#several-series-with-a-yaml-file)) |
| `mtl glossary <project> add 田中 Tanaka` | Also `list`, `remove`, `suggest` |
| `mtl story <project>` | Check who is meant with a second model and print the suggestions. `--notes` only drafts the story notes, `--who Reiko=she` settles a guess (also `he`, `unknown`), `--pages 1-5` limits it (chapters in a novel), `--again` also asks about unchanged pages, `--apply` uses the recommended suggestions, `--json` prints them for a script |
| `mtl models list` | Also `download`, `verify`, `delete` |
| `mtl profiles` | List profiles; `mtl profiles "<name>"` prints one as TOML |
| `mtl keys set anthropic` | Store an API key in the system keychain |
| `mtl fonts` | Fonts available for lettering |

### Several series with a YAML file

`mtl batch` imports, translates, checks and exports a list of series the way a
file says. Write an example with every setting explained, change it, check it,
then run it:

```powershell
.\mtl.exe batch series.yaml --example
.\mtl.exe batch series.yaml --check
.\mtl.exe batch series.yaml
```

A short one looks like this:

```yaml
defaults:
  profile: Local, 8 GB GPU
  from: ja
  to: [en, es]
  story_check: report      # or apply, or off
  out: D:\Translated
  export: { format: cbz, by_chapter: true }

series:
  - input: D:\Manga\Series A
  - input: D:\Manga\Series B
    to: en
    glossary: { 魔王: Demon King }
    characters:
      玲子: { name: Reiko, is: she }
```

- **Run it again** whenever you like: finished pages are not done twice, and
  chapters added to a series folder since then are picked up.
- **Story check** works on English translations. `report` writes the lines worth
  a look to a text file beside the export and changes nothing. `apply` also uses
  the suggestions the check recommends, without asking. It fixes some lines and
  spoils others, so prefer `report` if someone will read the result. Every
  change `apply` makes is listed, with the line as it was, in a second file.
- Each series becomes a normal project, so you can open it in the app afterwards.
- One series that fails does not stop the others. The exit code is 0 if all went
  well, 2 if something failed and 130 if you stopped it.
- `--only "Series A"` runs one series, and `--yes` downloads missing models
  without asking, for scripts.
- At most 5,000 pages can be imported at once.

## Privacy

The app collects nothing and has no telemetry. See [PRIVACY.md](PRIVACY.md).

All network access goes through one module that, during a run, allows only
`127.0.0.1` in local-only mode. Downloads are a separate step, limited to the
hosts in the registry. Each run records the hosts contacted and bytes sent.
API keys are kept in the system keychain and never written to profiles,
projects or logs. Details: [docs/SECURITY.md](docs/SECURITY.md).

## Building from source

You only need this to change the code; everyone else can use the
[downloads](#download).

### Desktop app

Building needs Rust 1.94 or newer, Node.js 20 or newer and, on Windows, the
Visual Studio C++ build tools and WebView2 (included with Windows 11).

```powershell
cd app
```

```powershell
npm ci
```

```powershell
npx tauri build --no-bundle
```

The app is `target\release\manga-translator.exe`.

### Command line only

This needs Rust 1.89 or newer (and the Visual Studio C++ build tools on Windows).

```powershell
cargo build --release -p mt-cli
```

### Release build (Windows)

```powershell
powershell -ExecutionPolicy Bypass -File scripts\release.ps1
```

This writes two files to `release\`:

- `Manga-Translator-<version>-windows-x64.zip`: the portable app. Unzip it
  anywhere and run `Manga Translator.exe`; nothing is installed.
- `Manga-Translator-<version>-windows-x64-setup.exe`: an installer that adds a
  Start menu entry and an uninstaller, and installs WebView2 if it is missing.
  It needs no administrator rights.

Both carry Microsoft's C++ runtime (`msvcp140*.dll`, `vcruntime140*.dll`) and
`DirectML.dll` next to the exe, so a PC without the Visual C++ Redistributable
can run the app. The script copies them from the local Visual Studio install
and refuses any that lack a valid Microsoft signature.

GitHub Actions runs the same script: start **Release** from the Actions tab
to get both files as downloads, or push a tag such as `v0.1.0` to also get a
draft release. **CI** runs the tests and builds on every push.

### Microsoft Store (MSIX)

`scripts\msix.ps1` builds an MSIX package for the Microsoft Store, with the
translation engine and the PDF reader inside it. See [docs/MSIX.md](docs/MSIX.md).

### Steam

`scripts\steam\app_build_4994900.vdf` uploads the Windows build with
`steamcmd`. See [docs/STEAM.md](docs/STEAM.md).

### Linux and macOS

The **Release** workflow also builds an AppImage and a `.deb` for Linux (x86-64; Ubuntu 24.04, Debian 13,
Fedora 40 or newer, since the bundled ONNX Runtime needs glibc 2.38) and a
`.dmg` for macOS (Apple Silicon, macOS 13.4 or newer, which the bundled ONNX Runtime needs).

- Building on Linux needs the WebKitGTK development packages:
  `sudo apt install libwebkit2gtk-4.1-dev libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev`.
- Speed: translation runs on the GPU through llama.cpp (Vulkan on Linux, Metal
  on macOS). Detection, reading and cleaning use CoreML on macOS; on Linux
  they use the processor, or CUDA on NVIDIA cards in a build made with
  `--features cuda`.
- API keys go to the macOS Keychain, or on Linux to GNOME Keyring or KWallet.
  Without either, use `env:` or `file:` key references.
- The macOS app is not signed by an Apple developer account. Instead of
  **Open Anyway** (see [Download](#download)), you can run
  `xattr -dr com.apple.quarantine "/Applications/Manga Translator.app"`.

## Licences

The app is Apache-2.0 ([LICENSE](LICENSE)). Models are downloaded separately and
keep their own licences. Note the **PLaMo Community License**: free for
personal use; commercial use needs registration with Preferred Networks.
If you publish a whole translated book made with PLaMo, say so in the book
(for example on the copyright page). The app is **Built with PLaMo**.
Also note the **GPL-3.0** text-mask weights.
See [THIRD_PARTY.md](THIRD_PARTY.md).

## Documentation

- [CONTEXT.md](CONTEXT.md): state of the project, decisions and next steps
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): how the pipeline works
- [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md): building, testing and adding models
- [docs/LETTERING.md](docs/LETTERING.md): the lettering rules and where they come from
- [docs/SECURITY.md](docs/SECURITY.md): privacy, supply chain and the download audit
- [Manga translator design document.md](Manga%20translator%20design%20document.md): the original design
