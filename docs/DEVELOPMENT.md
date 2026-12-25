# Development

## Build and test

```powershell
cargo test --workspace
```

```powershell
cargo build --release -p mt-cli
```

Debug builds optimise dependencies (see `[profile.dev]` in `Cargo.toml`),
because image code is unusably slow otherwise. `target/debug/mtl.exe` is fine
for trying things.

The tests need no models or network. To try the real pipeline, install models
with `mtl models download <id>` and run `mtl run <folder of pages>`.

## Desktop app

```powershell
cd app
```

```powershell
npm ci
```

```powershell
npx tauri dev
```

`tauri dev` serves the front end from Vite with hot reload. `npx tauri build
--no-bundle` makes the release program in `target/release`. To drive a running
app from a script, start it with
`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333` and use
the Chrome DevTools Protocol on that port.

## Before adding a dependency

npm packages are pinned to exact versions and may not run install scripts
(`app/.npmrc`). Lock first, audit, then install:

```powershell
npm install --package-lock-only --ignore-scripts
```

Run the audit after `Cargo.lock` or `app/package-lock.json` changes:

```powershell
python -I tools/audit_deps.py
```

It exits with an error if any package is known to be malicious (`--strict`:
any advisory).

## Adding a model to the registry

1. Pin the URL to a commit (`/resolve/<commit>/`) or a release tag.
2. Compare the SHA-256 with the host's own record (Hugging Face shows the LFS
   hash; GitHub release assets have a digest), and check build attestations
   where they exist.
3. Download it to a scratch folder and run the structure check
   (`mt_models::inspect`) before anything loads it.
4. Add the entry with `size_bytes`, licence, `min_memory_gb` and, for
   translation models, `prompt_style`. Models for the story check have
   `stage = "review"`.
5. Record the checks in [SECURITY.md](SECURITY.md).

## Tuning the story check

- Prompts: `prompts/story-notes.system.md`, `story-gender`, `story-choose`,
  `story-judge` and `story-fix`, in the order they are used. To try changes
  without building, put a file of the same name in `~/.manga-translator/prompts/`.
  Changing one of the last three makes every page due again; the notes are only
  drafted again when asked to (`--notes`). The data in each request is put
  together in `notes.rs` and `check.rs`.
- What is recommended, listed or dismissed: `verdict` in
  `crates/core/src/story/verdict.rs`, `doubtful` above it for which words are
  looked at twice, and `line_status` below it for the whole line. All are pure
  functions with tables of tests. `RECOMMEND = false` in the same file turns off
  everything recommended, and with it the badge and **Use all recommended**.
- Which words are opened, the exceptions, and which corrections are taken:
  the lists and `opened` and `repair` in `crates/core/src/story/words.rs`.
- Verbs that are put right after a swap: the lists in
  `crates/core/src/story/grammar.rs`.
- Words that prove a gender: the lists in `crates/core/src/story/notes.rs`.
- After changing a rule, raise `VERSION` in `crates/core/src/story/run.rs`: every
  page is due again, but kept replies are used, so mostly no model is needed.
- Fields of a JSON reply are written in the order given in the code, because a
  model that names its choice first and its reason later chooses worse. That is
  why the replies are held to a grammar (`story/ask.rs`) and not a JSON schema:
  this app's JSON objects are sorted by key.
- To try it without the model, set the profile's `[review]` section to
  `backend = "openai-compat"` and the address of a stand-in server on this
  computer; the tests in `story/run.rs` have one.

## Logs

`mtl -v` prints stage details. `MTL_LOG` takes a tracing filter, for example
`MTL_LOG=debug`. Translation requests and replies are in each project's `logs/`.
