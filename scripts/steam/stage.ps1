# Builds release\steam\, the folder the Steam build uploads: the portable app
# folder from scripts\release.ps1, plus a WebView2 install step that Steam runs
# once per install (installscript.vdf -> _CommonRedist\WebView2\).
#
#   powershell -ExecutionPolicy Bypass -File scripts\steam\stage.ps1
#
# Downloads Microsoft's WebView2 bootstrapper (about 2 MB) and stops unless it
# carries a valid Microsoft signature. On a PC without WebView2, the
# bootstrapper fetches the runtime from Microsoft.

$ErrorActionPreference = 'Stop'
$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
Set-Location $root
$version = (Get-Content app\src-tauri\tauri.conf.json -Raw | ConvertFrom-Json).version
$app = "release\Manga-Translator-$version-windows-x64"
if (-not (Test-Path "$app\Manga Translator.exe")) { throw "$app is missing: run scripts\release.ps1 first." }

$dl = 'target-steam\webview2-download'
if (Test-Path $dl) { Remove-Item $dl -Recurse -Force }
New-Item -ItemType Directory -Force $dl | Out-Null
$boot = "$dl\MicrosoftEdgeWebview2Setup.exe"
Invoke-WebRequest 'https://go.microsoft.com/fwlink/p/?LinkId=2124703' -OutFile $boot -UseBasicParsing
$s = Get-AuthenticodeSignature $boot
if ($s.Status -ne 'Valid' -or $s.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation') {
    throw "The WebView2 bootstrapper is not signed by Microsoft ($($s.Status))."
}

$stage = 'release\steam'
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
Copy-Item $app $stage -Recurse
$wv = "$stage\_CommonRedist\WebView2"
New-Item -ItemType Directory -Force $wv | Out-Null
Copy-Item $boot, scripts\steam\install-webview2.cmd $wv
# Steam signs the install script during the upload and may rewrite the copy.
Copy-Item scripts\steam\installscript.vdf $stage
"Staged $stage for Ori's Manga Translator $version (WebView2 bootstrapper signed by $($s.SignerCertificate.Subject -replace ',.*'))"
