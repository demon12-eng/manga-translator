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

1. ~~Library logo position~~ (done).
2. **Release date:** set the planned release date for both the app and the
   pack. (The pack's price is set: US$2.99, exchange-rate conversion only, so
   every currency is the plain equivalent of $2.99, with $2.99 in the regional
   US-dollar groups. Registration with Preferred Networks is under way.)
3. **Making it free:** Steam only makes an app free when the app is created
   that way, or through a support request ("Switching a game from Paid to
   Free" in the Free To Play docs). Ask Valve to switch app 4994900 to Free to
   Play before release. Suggested message (Steamworks → Support → Help with
   publishing):

   > Please switch my unreleased app 4994900 (Ori's Manga Translator) to Free
   > to Play. It was created as a paid app by mistake, has never been released
   > and has no purchasers. Its paid Supporter Pack DLC (5937110) should stay
   > paid. Thank you.
4. **Store tags:** edit them on the store page itself (sign in to
   store.steampowered.com, open the app in beta mode).
5. **Publish Steamworks settings:** App Admin → Publish, so the new name,
   install folder, launch option and depot settings take effect.
6. **Upload the build** (below), set it live on the `default` branch, then
   submit the store page and build for review.

## Uploading a build

Builds go up with `steamcmd` from the Steamworks SDK
(partner.steamgames.com → Downloads). Sign-in needs your Steam password and
Steam Guard, so you run it yourself:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\release.ps1
steamcmd +login <your Steam login> +run_app_build "$PWD\scripts\steam\app_build_4994900.vdf" +quit
```

The script uploads `release\Manga-Translator-0.1.0-windows-x64\` to the app's
depot and `release\supporter-pack\` to the Supporter Pack depot. The app files are the same
files as the portable zip, Visual C++ runtime included, so no Steam redist is
needed). Logs go to `target-steam\`. Then, in Steamworks → SteamPipe →
Builds, set the new build live on `default`.

Update the version in the `.vdf` paths and description for each release.
