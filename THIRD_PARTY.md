# Third-party components

## Bundled with the app

| Component | Licence | Notes |
| --- | --- | --- |
| Comic Neue | SIL OFL 1.1 | `assets/fonts/OFL-ComicNeue.txt` |
| Bangers | SIL OFL 1.1 | `assets/fonts/OFL-Bangers.txt` |
| Patrick Hand | SIL OFL 1.1 | `assets/fonts/OFL-PatrickHand.txt` |
| Noto Sans JP | SIL OFL 1.1 | `assets/fonts/OFL-NotoSansJP.txt` |
| ONNX Runtime (with DirectML on Windows) | MIT | Fetched at build time by the `ort` crate, checked against a hash pinned in that crate |
| Microsoft Visual C++ runtime (`msvcp140.dll`, `msvcp140_1.dll`, `vcruntime140.dll`, `vcruntime140_1.dll`) | Visual Studio licence, redistributable code | Shipped next to the exe in release builds, copied from the Visual Studio redistributable folder (`VC\Redist\MSVC`) |
| DirectML (`DirectML.dll`) | Microsoft DirectML licence, redistributable | Fetched with ONNX Runtime; shipped next to the exe |
| UnRAR (through the `unrar` crate) | UnRAR licence, below | Used only to read CBR files |
| Hyphenation patterns (through the `hypher` crate) | LPPL, MPL, MIT or BSD-3, per language | English, French, German, Italian, Polish, Portuguese, Russian and Spanish are built in. The crate's README states it ships only permissively licensed patterns; each pattern file's licence is in the [hypher repository](https://github.com/typst/hypher/tree/main/patterns), not in the published crate |
| Rust crates | Mostly MIT or Apache-2.0 | See `Cargo.lock`; run `cargo license` for a full list |

### UnRAR licence, paragraph 2

> UnRAR source code may be used in any software to handle RAR archives
> without limitations free of charge, but cannot be used to develop RAR
> (WinRAR) compatible archiver and to re-create RAR compression algorithm,
> which is proprietary. Distribution of modified UnRAR source code in separate
> form or as a part of other software is permitted, provided that full text of
> this paragraph, starting from "UnRAR source code" words, is included in
> license, or in documentation if license is not available, and in source code
> comments of resulting package.

## Downloaded on request

The model manager and `mtl models download` show each licence before
downloading. Nothing below is shipped with the app, except that the
Microsoft Store package carries llama.cpp server and PDFium (their licences
are in its `licenses` and `runtimes` folders).

| Download | Licence |
| --- | --- |
| comic-text-and-bubble-detector (ogkalu) | Apache-2.0 |
| comic-text-detector ONNX (mayocream) | **GPL-3.0** at the source (dmMaze/comic-text-detector), although the download page says Apache-2.0 |
| manga-ocr ONNX (kha-white, converted by mayocream) | Apache-2.0 |
| PaddleOCR text readers: PP-OCRv6 small (Chinese, English), PP-OCRv5 Korean, Latin and Cyrillic (PaddlePaddle) | Apache-2.0 |
| LaMa for manga (ogkalu) | Apache-2.0 |
| PLaMo 3 Translate 2B / 8B (Preferred Networks) | **PLaMo Community License**: free for personal use; commercial use needs registration with Preferred Networks and yearly revenue under ¥1 billion. Products must say "Built with PLaMo", and a translated book published in full must say PLaMo was used. |
| Hy-MT2 1.8B / 7B / 30B-A3B (Tencent) | Apache-2.0 |
| Gemma 4 12B, only for the optional story check (Google) | Apache-2.0 |
| llama.cpp server b13550 (inside the MSIX package; downloaded by the other editions) | MIT |
| PDFium build 8218 (bblanchon/pdfium-binaries; inside the MSIX package, downloaded by the other editions) | BSD-3-Clause and others (Chromium) |
