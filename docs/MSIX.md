# Microsoft Store (MSIX)

The Store edition is the same app in an MSIX package. The Store signs it, so
Windows trusts it without a certificate of ours, and it installs and updates
through the Store.

## How it differs from the zip and installer

- **llama-server and PDFium are inside the package** (`runtimes\` next to the
  exe), not downloaded later. Store policy 10.2.2 forbids changing what an app
  does through code it downloads; carrying the programs avoids the question.
  The app uses a bundled runtime when its file list matches the registry
  (`Store::bundled_dir` in `crates/models`), and refuses to delete it.
  Models (ONNX, GGUF) are still downloaded on request: they are data, checked
  by hash and structure as always.
- `mtl.exe` (the command line) is not in the package; it stays in the zip.
- Settings, models and projects live in `%USERPROFILE%\.manga-translator`, as
  with the other editions, so they are shared with a zip copy on the same PC.
  The window's own browser data goes to the package's private folder, and is
  removed with the app.
- Version: the Store reserves the fourth number and refuses 0 as the first, so
  app version `a.b.c` is packaged as `(a+1).b.c.0`; 0.1.0 is `1.1.0.0`.

## Building

Needs what `scripts\release.ps1` needs, plus the Windows SDK (for
`makeappx.exe` and `signtool.exe`).

```powershell
powershell -ExecutionPolicy Bypass -File scripts\msix.ps1
```

The result is `release\Manga-Translator-<version>-x64.msix`. The script
downloads llama-server and PDFium into a scratch folder through the registry
(hash-checked, as in the app), copies them into the package, makes the tile
pictures from `app\src-tauri\icons\icon.png`, and fills in
`packaging\msix\AppxManifest.xml`. `makeappx` checks the manifest against its
schema. Set `CARGO_TARGET_DIR` to build while a copy of the app is running.

## Package identity

`packaging\msix\identity.json` holds the Store identity of *Ori's Manga
Translator* (Store ID `9N5NH7LD0DCW`, publisher *Orian Apps*). For a test
build of your own, the values come from Partner Center (*Apps and games* → the app → *Product management* →
*Product identity*), exactly, case and spaces included:

| identity.json | Partner Center |
| --- | --- |
| `name` | Package/Identity/Name |
| `publisher` | Package/Identity/Publisher (starts with `CN=`) |
| `publisherDisplayName` | Package/Properties/PublisherDisplayName |
| `displayName` | The reserved app name |

## Trying the package on your own PC

**With Developer Mode on** (*Settings → System → For developers*), the
package's folder can be installed as it is, with no signing or certificate:

```powershell
Add-AppxPackage -Register release\msix-layout\AppxManifest.xml
```

It then appears in Start as *Manga Translator* and runs from that folder.
Remove it with:

```powershell
Get-AppxPackage OrianApps.OrisMangaTranslator | Remove-AppxPackage
```

**Without Developer Mode**, the `.msix` itself must be signed to install. `-TestSign` signs it with a self-signed
certificate made for `publisher` and saves the certificate as
`release\msix-test-certificate.cer`:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\msix.ps1 -NoBuild -TestSign
```

Windows installs it only if it trusts that certificate. This changes a
security setting, so do it yourself, as administrator, and remove the
certificate afterwards:

```powershell
Import-Certificate -FilePath release\msix-test-certificate.cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople
```

```powershell
Add-AppxPackage release\Manga-Translator-0.1.6-x64.msix
```

To remove both afterwards: uninstall *Manga Translator* from Start, then
delete the certificate from *Manage computer certificates* → *Trusted People*.

## Submitting

1. Put the Partner Center identity in `packaging\msix\identity.json` and build
   without `-TestSign` (the Store signs).
2. Optionally run the Windows App Certification Kit
   (`appcert.exe` from the Windows SDK) on the installed test package; the
   Store runs the same checks.
3. In Partner Center, under *Packages*, upload the `.msix`.
4. **Restricted capability:** the package declares `runFullTrust`, which every
   packaged desktop app needs. Partner Center asks why in a *Restricted
   capabilities* box; the answer given for 1.1.3.0 explained that it is a Win32
   (Rust + WebView2) app that starts the bundled llama-server.exe on localhost,
   runs ONNX Runtime with DirectML, reads and writes the files the user picks,
   keeps models and settings in `%USERPROFILE%\.manga-translator` and API keys
   in Credential Manager, needs no administrator rights, installs no services
   or drivers, and collects no personal data (with the privacy policy link).
   It asks again with every new package, now under *Submission options* in a
   box of 500 characters; the `runFullTrust` warning on the package is only this
   question.
5. Store listing: description, screenshots (at least one, 1366 × 768 or
   larger), category (Books & reference or Productivity), age rating
   questionnaire, and a privacy policy URL: [PRIVACY.md](../PRIVACY.md), at
   <https://github.com/demon12-eng/manga-translator/blob/main/PRIVACY.md>.
6. **Keywords** (in the Store listing; Store search uses them): manga
   translator, comic translator, manhwa translator, manhua translator, webtoon
   translator, light novel translator, manga OCR. The form reads the box only
   when you leave it: click somewhere else on the page before *Save*, then
   reopen the listing to check that the keywords are still there.
7. Pricing: free.

## Tested

On Windows 11 (2026-12-21), the folder installed with Developer Mode:

- starts from Start as a packaged app (package `MangaTranslator.Test`,
  version 1.1.0.0) and shows the home screen;
- with an empty data folder, `models list` shows llama-server and PDFium as
  installed and bundled, so nothing has to be downloaded to run them.

The signed `.msix` itself has not been installed (that needs the test
certificate trusted, which is the owner's step), and the Windows App
Certification Kit has not been run.

## Not done yet

- Submission 1 (version 1.1.0.0) was cancelled during certification on
  2026-12-21: its exe held the Windows user name in error-message paths.
- Submission 2 (version 1.1.3.0, app 0.1.3, built with the path fix) was sent
  for certification on 2026-12-21: Books + reference / Reference, rated 3+ /
  Everyone, English listing with five screenshots of an original sample page.
  Approved and live on 2026-12-22:
  <https://apps.microsoft.com/detail/9N5NH7LD0DCW>.
- Listing update sent for certification on 2026-12-22, same package: the seven
  keywords above (the first listing had none) and "Built with PLaMo" in the
  description. Approved. The public catalog's `SearchTitles` lists the keywords.
- Submission 3 (version 1.1.5.0, app 0.1.5) was sent for certification on
  2026-12-25, with new release notes and a *Recent versions* list at the end of
  the description. Update both with every release; the Store shows only the
  latest version's notes. Approved and live the same day.
- Submission 4 (version 1.1.6.0, app 0.1.6) was sent for certification on
  2026-12-30. The package has no `mtl` command line, so the listing does not
  mention batch files.
- No Arm64 package.
- No GitHub Actions job for the MSIX; it is built locally.
