# Manga Translator

A free, open-source program that translates manga pages on your own computer.
It finds the text, reads it, translates it, paints it out and letters the
translation back in. With a local profile no page, text or image leaves the
machine; with a cloud profile only the translation step talks to a provider,
using your own API key.

> **Status: early development (v0.1).** The pipeline and the `mtl` command work
> end to end on Windows. The desktop app is being built. See
> [CHANGELOG.md](CHANGELOG.md) and [CONTEXT.md](CONTEXT.md).

## What it does

| Step | What happens | Runs on |
| --- | --- | --- |
| Import | JPG, PNG, WebP, AVIF, PDF, CBZ/ZIP, CBR or a folder. Optional denoise, descreen, upscale and webtoon slicing. | This computer |
| Detect | Finds speech bubbles, text in bubbles and free text, plus a pixel mask of the lettering. Panels are found to set the reading order. | ONNX Runtime (GPU or CPU) |
| OCR | Reads Japanese, vertical or horizontal, with manga-ocr. Short kana-only free text is tagged as a sound effect. | ONNX Runtime |
| Translate | One request per page with the glossary, character sheet and the previous page as context. | Bundled llama.cpp server, or your own Ollama / LM Studio / OpenAI-compatible server, Anthropic or Gemini |
| Inpaint | Flat fill on plain bubbles, LaMa where text sits on art or screentone. | ONNX Runtime |
| Typeset | Fits the text to the bubble's real outline, balanced lines, comic lettering rules, vertical text for Japanese or Chinese. | This computer |

Every step saves its result in the project folder with a hash of its inputs, so
a run can be stopped and continued, and an edit redoes only what depends on it.

## Quick start (command line)

Building needs Rust 1.88 or newer. On Windows it also needs the Visual Studio
C++ build tools.

```powershell
cargo build --release -p mt-cli
```

```powershell
.\target\release\mtl.exe run "D:\Manga\Chapter 01.cbz" --profile "Local, 8 GB GPU" --export cbz
```

The first run lists the models the profile needs (name, size, host, licence)
and asks before downloading them. Each file is checked against the SHA-256
pinned in [registry/models.toml](registry/models.toml).

Other commands:

| Command | Does |
| --- | --- |
| `mtl status <project>` | Which stage is done, out of date or failed for each page, and what needs a look |
| `mtl run <project> --from translate` | Redo translation and what follows |
| `mtl export <project> -f pdf` | `png`, `jpg`, `webp`, `cbz`, `pdf`, or the script as `json` / `txt` |
| `mtl glossary <project> add 田中 Tanaka` | Also `list`, `remove`, `suggest` |
| `mtl models list` | Also `download`, `verify`, `delete` |
| `mtl profiles` | List profiles; `mtl profiles "<name>"` prints one as TOML |
| `mtl keys set anthropic` | Store an API key in the system keychain |
| `mtl fonts` | Fonts available for lettering |

## Profiles

Three starter profiles ship in [profiles/](profiles):

| Profile | Translation model | Needs |
| --- | --- | --- |
| Local, 8 GB GPU | PLaMo 3 Translate 8B | About 7 GB of GPU or main memory |
| Local, CPU only | Hy-MT2 1.8B | About 2.5 GB of main memory, no GPU |
| Cloud translation, rest local | Claude Sonnet 5.5 (your key) | An Anthropic API key |

Your own profiles are TOML files in `~/.manga-translator/profiles/`. A profile
with `local_only = true` cannot name a remote backend.

## Privacy

All network access goes through one module that, during a run, allows only
`127.0.0.1` in local-only mode. Downloads are a separate step, limited to the
hosts in the registry. Each run records the hosts contacted and bytes sent.
API keys are kept in the system keychain and never written to profiles,
projects or logs. Details: [docs/SECURITY.md](docs/SECURITY.md).

## Licences

The app is Apache-2.0 ([LICENSE](LICENSE)). Models are downloaded separately and
keep their own licences. Note the **PLaMo Community License** (free for
personal and other non-commercial use) and the **GPL-3.0** text-mask weights.
See [THIRD_PARTY.md](THIRD_PARTY.md).

## Documentation

- [CONTEXT.md](CONTEXT.md): state of the project, decisions and next steps
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): how the pipeline works
- [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md): building, testing and adding models
- [docs/SECURITY.md](docs/SECURITY.md): privacy, supply chain and the download audit
- [Manga translator design document.md](Manga%20translator%20design%20document.md): the original design
