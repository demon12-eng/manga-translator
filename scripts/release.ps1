# Builds a Windows release: a portable zip and an installer, in release\.
#
# Both carry Microsoft's C++ runtime DLLs next to the exe, so the app starts
# on a PC without the Visual C++ Redistributable. The DLLs come from the
# Visual Studio install that builds the app and must carry a valid Microsoft
# signature; nothing is downloaded here except what cargo and npm fetch.
#
#   powershell -ExecutionPolicy Bypass -File scripts\release.ps1

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Set-Location $root
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { $env:Path = "$HOME\.cargo\bin;$env:Path" }
$version = (Get-Content app\src-tauri\tauri.conf.json -Raw | ConvertFrom-Json).version
# Cargo's output folder; set CARGO_TARGET_DIR to build beside a running copy.
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }

function Assert-Microsoft($path) {
    $s = Get-AuthenticodeSignature $path
    if ($s.Status -ne 'Valid' -or $s.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation') {
        throw "$path is not signed by Microsoft ($($s.Status))."
    }
}

# 1. Microsoft's C++ runtime, from the newest Visual Studio redistributable folder.
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vs = & $vswhere -latest -products * -property installationPath
$crt = Get-ChildItem "$vs\VC\Redist\MSVC\*\x64\Microsoft.VC14*.CRT" -Directory |
    Where-Object { $_.Parent.Parent.Name -match '^\d+(\.\d+)+$' } |
    Sort-Object { [version]$_.Parent.Parent.Name } |
    Select-Object -Last 1
if (-not $crt) { throw "No Visual C++ redistributable folder under $vs." }
$runtime = 'msvcp140.dll', 'msvcp140_1.dll', 'vcruntime140.dll', 'vcruntime140_1.dll'

# 2. The command-line tool; its build also fetches DirectML.dll.
cargo build --release -p mt-cli
if ($LASTEXITCODE) { throw 'cargo build failed' }

$redist = 'app\src-tauri\redist'
New-Item -ItemType Directory -Force $redist | Out-Null
foreach ($d in $runtime) { Copy-Item "$($crt.FullName)\$d" $redist -Force }
Copy-Item "$target\release\DirectML.dll", "$target\release\mtl.exe" $redist -Force
foreach ($d in $runtime + 'DirectML.dll') { Assert-Microsoft "$redist\$d" }

# 3. The app and its installer; the release config adds the files above.
Push-Location app
npx tauri build --config src-tauri/tauri.release.conf.json
$failed = $LASTEXITCODE
Pop-Location
if ($failed) { throw 'tauri build failed' }

# 4. The portable zip: everything in one folder.
$out = 'release'
$name = "Manga-Translator-$version-windows-x64"
$stage = "$out\$name"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item "$target\release\manga-translator.exe" "$stage\Manga Translator.exe"
Copy-Item "$redist\*" $stage
Copy-Item LICENSE, THIRD_PARTY.md, README.md $stage
Remove-Item "$out\$name.zip" -ErrorAction SilentlyContinue
# tar (bsdtar, part of Windows) writes "/" between folders as the zip format
# requires; Windows PowerShell's Compress-Archive writes "\", which other
# systems and some tools read as part of the file name.
tar.exe -a -c -f "$out\$name.zip" -C $out $name
if ($LASTEXITCODE -ne 0) { throw "zip failed" }

$setup = Get-ChildItem "$target\release\bundle\nsis\*_x64-setup.exe" | Sort-Object LastWriteTime | Select-Object -Last 1
Copy-Item $setup.FullName "$out\$name-setup.exe" -Force

Get-ChildItem "$out\$name.zip", "$out\$name-setup.exe" | ForEach-Object {
    '{0}  {1:N1} MB  SHA-256 {2}' -f $_.Name, ($_.Length / 1MB), (Get-FileHash $_.FullName).Hash
}
