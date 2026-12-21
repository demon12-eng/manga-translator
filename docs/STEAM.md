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
| Install folder | `Oris Manga Translator` |
| Launch option | `Manga Translator.exe`, Windows, 64-bit, x86 |

## What's filled in

- Store page: name, developer and publisher (Orian Apps), links, system
  requirements, genres (Utilities, Free To Play), About text, short
  description, content survey (generative AI declared).
- Store, library and screenshot images, made from the kitty icon. Steam allows
  no text on capsules other than the name, so the speech bubbles are empty.
- Shortcut and app icons.

## Still to do (account owner)

1. **Library logo position:** Graphical Assets → Library → *Open Placement
   Tool* opens a pop-up; pick bottom-left and save.
2. **Making it free:** Steam only makes an app free when the app is created
   that way, or through a support request ("Switching a game from Paid to
   Free" in the Free To Play docs). Ask Valve to switch app 4994900 to Free to
   Play before release.
3. **Store tags:** edit them on the store page itself (sign in to
   store.steampowered.com, open the app in beta mode).
4. **Publish Steamworks settings:** App Admin → Publish, so the new name,
   install folder, launch option and depot settings take effect.
5. **Upload the build** (below), set it live on the `default` branch, then
   submit the store page and build for review.

## Uploading a build

Builds go up with `steamcmd` from the Steamworks SDK
(partner.steamgames.com → Downloads). Sign-in needs your Steam password and
Steam Guard, so you run it yourself:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\release.ps1
steamcmd +login <your Steam login> +run_app_build "$PWD\scripts\steam\app_build_4994900.vdf" +quit
```

The script uploads `release\Manga-Translator-0.1.0-windows-x64\` (the same
files as the portable zip, Visual C++ runtime included, so no Steam redist is
needed). Logs go to `target-steam\`. Then, in Steamworks → SteamPipe →
Builds, set the new build live on `default`.

Update the version in the `.vdf` paths and description for each release.
