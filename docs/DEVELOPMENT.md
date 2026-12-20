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

## Before adding a dependency

Run the audit after `Cargo.lock` or `package-lock.json` changes:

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
   translation models, `prompt_style`.
5. Record the checks in [SECURITY.md](SECURITY.md).

## Logs

`mtl -v` prints stage details. `MTL_LOG` takes a tracing filter, for example
`MTL_LOG=debug`. Translation requests and replies are in each project's `logs/`.
