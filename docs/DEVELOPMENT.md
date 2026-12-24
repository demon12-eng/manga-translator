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

- Prompts: `prompts/story-notes.user.md` (drafting the notes),
  `prompts/story-check.system.md` and `prompts/story-check.user.md` (the second
  version). To try changes without building, put a file of the same name in
  `~/.manga-translator/prompts/`. A changed prompt makes every page due again.
- The rule that picks lines: `compare` in `crates/core/src/story/compare.rs`, a
  plain function with tests. The second version of every page is kept, so after
  changing the rule `mtl story <project>` applies it without asking the model.
- If a request or its reading changes in code, raise `VERSION` in
  `crates/core/src/story/run.rs` so that pages are asked about again.
- A second look at flagged lines by the same model can be added by writing a
  `Judge` (`crates/core/src/story.rs`) and setting `StoryOptions::judge`. It can
  recommend a suggestion, which turns on **Use all recommended**, and reword it.
- To try it without the model, set the profile's `[review]` section to
  `backend = "openai-compat"` and the address of any local server.

## Logs

`mtl -v` prints stage details. `MTL_LOG` takes a tracing filter, for example
`MTL_LOG=debug`. Translation requests and replies are in each project's `logs/`.
