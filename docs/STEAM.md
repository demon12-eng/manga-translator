# Steam

The app is **Ori's Manga Translator**, Steam app **4994900** (it reuses an
earlier draft app, so the Steamworks history still mentions "Ivory Falls").
It is a free Windows application for now; Linux and macOS depots can be added
later.

| Item | Value |
| --- | --- |
| App ID | 4994900 |
| Windows depot | 4994901 ("Ori's Manga Translator Windows", Windows, 64-bit only) |
| Store package | 1732710 (still a paid-type package; see "Making it free") |
| Supporter Pack DLC | app 5937110, package 2039219, depot 5937110 (wallpapers) |
| Install folder | `Oris Manga Translator` |
| Launch option | `Manga Translator.exe`, Windows, 64-bit, x86 |

## What's filled in

- Store page: name, developer and publisher (Orian Apps), links, system
  requirements, genres (Utilities, Free To Play), About text, short
  description, content survey (generative AI declared).
- Store, library and screenshot images, made from the kitty icon. Steam allows
  no text on capsules other than the name, so the speech bubbles are empty.
- Shortcut and app icons.

## Supporter Pack

The app is free with every feature. The **Supporter Pack** DLC (app 5937110) is
an optional paid way to say thanks: it unlocks nothing in the app and adds
eight kitty wallpapers (pastel and night; 1920×1080, 2560×1440, 3840×2160 and
a 1179×2556 phone size) in a `Supporter Pack Wallpapers` folder in the install
folder. Its store page, images, screenshots, supported system (Windows 64-bit)
and depot are set up; its content survey follows the base app's.

The wallpapers live in `release\supporter-pack\Supporter Pack Wallpapers\`
(not in git). They were drawn from `app/src-tauri/icons/icon.svg` with the same
canvas generator as the store art.

### PLaMo licence

Earning money from an app built around PLaMo counts as commercial use under
the PLaMo Community License. That is allowed free of charge if the licensee:

- registers first on Preferred Networks' form (linked from the licence,
  plamo.preferredai.jp/info/plamo-community-license-en), and
- has yearly revenue under ¥1 billion (with affiliates).

The product must also say **"Built with PLaMo"**: the app's home screen,
README and Steam About text now do. Register before setting a price on the
Supporter Pack.

## Still to do (account owner)

Done in Steamworks: logo position, store tags, Supporter Pack price (US$2.99,
exchange-rate conversion only), app converted to **Free to Play** on its
pricing page (no Valve ticket needed), a 30-second gameplay trailer, "no EULA",
"no redistributables" (the Visual C++ runtime ships next to the exe), and the
Steamworks settings published. Release date for both the app and the
Supporter Pack: **Thursday 28 January 2027**, 12:00 PM US Central, shown to
customers as "Coming Soon". The Supporter Pack's checklists are complete; it
appears on the app's store page once its own page has passed review.

Build 27584255 (0.1.3) was run through Steam for 5 minutes. On 21 December 2026 the app's store page, that build and the
Supporter Pack's store page were all submitted for review, with notes for the
testers. Valve answers by e-mail and on the Steamworks Support site: store
pages in about 3-5 business days, builds in up to 14. The pack shows on the
app's store page once its own page is approved. Later builds can be uploaded
during review: 27585239, the same 0.1.3 rebuilt without the Windows user name in
its error-message paths, replaced 27584255 on `default` the same day.
27673366 (0.1.5) went live on `default` on 25 December 2026.
**27801983 (0.1.6) was uploaded on 30 December 2026**, to be set live on
`default` in its place.

*Set Build Live Now* asks for confirmation in a browser dialog, so it has to be
clicked in a normal browser.

## Uploading a build

Builds go up with `steamcmd` from the Steamworks SDK
(`sdk\tools\ContentBuilder\builder\steamcmd.exe`). Sign-in needs your Steam
password and Steam Guard, so you type those yourself:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\release.ps1
powershell -ExecutionPolicy Bypass -File scripts\steam\stage.ps1
steamcmd +login <your Steam login> +run_app_build -desc "Ori's Manga Translator 0.1.6" "$PWD\scripts\steam\app_build_4994900.vdf" +quit
```

`stage.ps1` builds `release\steam\`: the portable zip's files (Visual C++
runtime included, so Steam installs no redistributables) plus a WebView2
install step. The build uploads it to the app's depot and
`release\supporter-pack\` to the Supporter Pack depot. Logs go to
`target-steam\`. Then, in Steamworks → SteamPipe → Builds, set the new build
live on `default`.

### WebView2

Microsoft's WebView2 Runtime draws the app's window. Windows 11 always has it
and nearly every Windows 10 PC does; the installer (`setup.exe`) adds it when
missing, and so does Steam: `installscript.vdf` runs
`_CommonRedist\WebView2\install-webview2.cmd` once per install. The script
checks Microsoft's registry key for the runtime and only runs Microsoft's
bootstrapper (`MicrosoftEdgeWebview2Setup.exe /silent /install`, downloaded and
signature-checked by `stage.ps1`) when it is missing. If that fails, for
example offline, Steam tries again at the next launch.
