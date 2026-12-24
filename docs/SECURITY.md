# Security and privacy

## Local-only mode

- `NetGate` (`crates/backends/src/netgate.rs`) is the only code that can open
  an HTTP connection. A run in local-only mode allows loopback addresses only;
  anything else is refused before a byte is sent, with an error naming the host.
- Remote requests that carry an API key must use HTTPS.
- Downloads use a separate gate that allows only the registry's hosts
  (`huggingface.co`, `hf.co`, `github.com`, `githubusercontent.com`) and never
  runs during a translation run.
- The bundled llama-server binds `127.0.0.1` on a free port and is started with
  `--offline`; inherited `LLAMA_*` and `HF_*` variables are removed. On Windows
  it runs in a job object, so it dies with the app.
- Each run stores the hosts contacted and bytes sent in `run.egress`.
- There is no telemetry, crash reporting or update check.

## Desktop app

- The page may run only the app's own scripts (strict Content Security
  Policy: no remote scripts, frames, forms or connections other than the app's
  own IPC).
- The window may use only the core commands and the open, save and message
  dialogs (`app/src-tauri/capabilities/default.json`). It has no file system
  or shell access of its own.
- Pictures are served only from the open project's picture folders, by file
  name pattern; `..` and every other path is refused (tested).
- API keys typed in Settings go straight to the system keychain and are never
  sent back to the page.

## Keys

- Stored in the system keychain (`keychain:manga-translator/<name>`), in an
  environment variable (`env:NAME`), or, only if chosen, in
  `~/.manga-translator/keys.plaintext.json` (`file:<name>`).
- Profiles hold only a reference. Saving a profile whose reference looks like
  a key is refused, and the error does not repeat the value.
- The key is replaced by `[redacted]` in every logged request and response.
  Base64 images are replaced by their size in logs.

## Supply chain

- [registry/models.toml](../registry/models.toml) pins each URL to a commit or
  release and lists its SHA-256 and size. A download that differs is deleted.
- After hashing, every model passes a structural check (`crates/models/src/inspect.rs`):
  ONNX files may use only standard operator domains, no external data, and no
  bytes the format does not account for. GGUF files must account for every
  byte. Both are scanned for embedded Windows, Linux or macOS programs.
  Pickle-based formats (`.pt`, `.bin`, `.pkl`, `.ckpt`) are refused.
- Runtime archives (llama.cpp, PDFium) are unpacked with path checks and a
  2 GB limit; the hash of every file unpacked is recorded and re-checked by
  `mtl models verify`.
- Imported archives: path checks, 200 MB per page, 8 GB and 5000 pages per
  import. Symbolic links in folders are not followed.
- `tools/audit_deps.py` checks every locked Rust and npm package against the
  OSV database; it fails on any known-malicious package.

## Audit of the files in the registry (2026-12-20)

Done before any of them was loaded, because model files on Hugging Face have
been used to hide crypto miners.

| Check | Result |
| --- | --- |
| SHA-256 of the seven model files against Hugging Face's own LFS hashes | Match |
| manga-ocr `vocab.txt` (small, not stored in LFS) | Hash recorded; nothing independent to compare with |
| llama.cpp b13550 and PDFium 8218 against GitHub's published digests | Match |
| `gh attestation verify` for both archives | Built by each project's own GitHub workflow |
| ONNX structure of five files | Standard operators only; no external data, local functions or embedded programs |
| GGUF structure (Hy-MT2 1.8B, PLaMo 8B) | Every byte accounted for, no embedded programs. Text such as "PowerShell" and "subprocess" is vocabulary (checked in context for Hy-MT2) |
| Hugging Face malware scans | Clean for five repositories; the scan of `mayocream/manga-ocr-onnx` had not finished |
| Libraries linked by llama-server and PDFium | Ordinary Windows, Vulkan, network and crypto libraries |
| Rust dependencies (445 packages) | No malicious packages. Five "unmaintained" notices: paste, ttf-parser, zbus_names, zvariant, zvariant_derive |
| Rust and npm after adding the desktop app (736 distinct Rust and npm package versions) | No malicious packages; the same five notices. All npm packages come from registry.npmjs.org with integrity hashes; the only one with an install script (fsevents, macOS only) is not run |
| Versions | Tauri and npm packages are the newest releases at least a week old, so a freshly hijacked release is not picked up |

### PaddleOCR readers (2026-12-21)

The four PaddleOCR text readers (`ppocr-*` in the registry) come from the
official `PaddlePaddle` organisation on Hugging Face, pinned to a commit. Each
`inference.onnx` was downloaded through the app, matched its pinned SHA-256 and
passed the ONNX structure check (standard operators only, no external data, no
embedded programs). The `inference.yml` files hold only the character list and
preprocessing settings, and are read by a small parser that takes nothing else
from them.

### Gemma 4 12B, story check (2026-12-24)

`gemma-4-12b-it-qat-q4_0` comes from the official `google` organisation on
Hugging Face, pinned to a commit, with its size and SHA-256 recorded in the
registry. The file has **not** been downloaded on the development machine, so
the structure check (step 3 under "Adding a model" in DEVELOPMENT.md) is still
to be done. The app itself checks the hash and the structure of every download
before use.

### What could not be checked

- Windows Defender is turned off on the development machine and Malwarebytes
  is the active antivirus; no on-demand antivirus scan of the files was run.
- The llama.cpp and PDFium files are not Authenticode-signed (upstream does not sign them).
- The structural checks find known kinds of hidden content, not every possible
  one. A GGUF or ONNX file is data for llama.cpp or ONNX Runtime; their own
  parsers remain an attack surface.

## Reporting a problem

The repository is private. Contact the owner directly.
