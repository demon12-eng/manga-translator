# Builds an MSIX package for the Microsoft Store, in release\.
#
#   powershell -ExecutionPolicy Bypass -File scripts\msix.ps1
#
# It builds the portable app with scripts\release.ps1 (or, with -NoBuild,
# takes the one already in release\) and adds what a Store package needs:
#   - llama-server and PDFium inside the package (runtimes\), because a Store
#     app should not download programs. They are downloaded here through the
#     registry, with the same hash checks as in the app. Models are still
#     downloaded by the app; they are data.
#   - the package description (packaging\msix\AppxManifest.xml) with the
#     identity from packaging\msix\identity.json, and tile pictures.
# The Store signs the package. -TestSign signs it with a self-signed
# certificate for installing on this PC (see docs\MSIX.md).

param(
    [string]$Identity = "packaging\msix\identity.json",
    [switch]$TestSign,
    # Use the portable app already in release\ instead of building it again.
    [switch]$NoBuild
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Set-Location $root
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { $env:Path = "$HOME\.cargo\bin;$env:Path" }
$version = (Get-Content app\src-tauri\tauri.conf.json -Raw | ConvertFrom-Json).version
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
$mtl = "$target\release\mtl.exe"
$id = Get-Content $Identity -Raw | ConvertFrom-Json

# The Store reserves the fourth number and refuses 0 as the first, so app
# version a.b.c becomes (a+1).b.c.0: 0.1.0 is 1.1.0.0. Always increasing.
$v = [version]$version
$msixVersion = "$($v.Major + 1).$($v.Minor).$($v.Build).0"

$sdk = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\makeappx.exe" |
    Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1
if (-not $sdk) { throw 'makeappx.exe not found: install the Windows SDK.' }
$tools = $sdk.DirectoryName

# 1. The portable app.
$name = "Manga-Translator-$version-windows-x64"
$app = "release\$name"
if (-not $NoBuild -or -not (Test-Path "$app\Manga Translator.exe")) {
    & powershell -ExecutionPolicy Bypass -File scripts\release.ps1
    if ($LASTEXITCODE) { throw 'release.ps1 failed' }
}

# 2. The package layout.
$layout = "release\msix-layout"
if (Test-Path $layout) { Remove-Item $layout -Recurse -Force }
New-Item -ItemType Directory -Force "$layout\Assets", "$layout\runtimes" | Out-Null
Copy-Item "$app\Manga Translator.exe" "$layout\MangaTranslator.exe"
Get-ChildItem $app -Filter *.dll | Copy-Item -Destination $layout
Copy-Item LICENSE, THIRD_PARTY.md $layout
# Licences of the bundled programs that their downloads do not carry.
New-Item -ItemType Directory -Force "$layout\licenses" | Out-Null
Copy-Item packaging\licenses\* "$layout\licenses"

# 3. llama-server and PDFium, downloaded and checked by the registry into a
#    scratch home, then copied with their checked file lists.
$scratch = Join-Path $env:TEMP "mtl-msix-$PID"
$env:MTL_HOME = $scratch
try {
    $ids = & $mtl models list --json | ForEach-Object { $_ | ConvertFrom-Json } |
        Where-Object { $_.kind -eq 'runtime' } | ForEach-Object { $_.id }
    if (-not $ids) { throw 'No runtimes listed for this platform.' }
    foreach ($r in $ids) {
        & $mtl models download $r --yes
        if ($LASTEXITCODE) { throw "download of $r failed" }
        & $mtl models verify $r
        if ($LASTEXITCODE) { throw "$r did not verify" }
        Copy-Item "$scratch\models\$r" "$layout\runtimes\$r" -Recurse
    }
} finally {
    Remove-Item Env:\MTL_HOME
    Remove-Item $scratch -Recurse -Force -ErrorAction SilentlyContinue
}

# 4. Tile and Store pictures from the app icon.
Add-Type -AssemblyName System.Drawing
$icon = [System.Drawing.Image]::FromFile((Resolve-Path app\src-tauri\icons\icon.png))
function Save-Tile($file, $w, $h, $iconSize) {
    $bmp = New-Object System.Drawing.Bitmap $w, $h
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = 'HighQualityBicubic'
    $g.Clear([System.Drawing.Color]::Transparent)
    $g.DrawImage($icon, [int](($w - $iconSize) / 2), [int](($h - $iconSize) / 2), $iconSize, $iconSize)
    $bmp.Save((Join-Path (Resolve-Path "$layout\Assets") $file), [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()
}
Save-Tile 'StoreLogo.png' 50 50 50
Save-Tile 'Square44x44Logo.png' 44 44 44
Save-Tile 'Square44x44Logo.targetsize-44_altform-unplated.png' 44 44 44
Save-Tile 'Square150x150Logo.png' 150 150 110
Save-Tile 'Wide310x150Logo.png' 310 150 110
$icon.Dispose()

# 5. The manifest.
function Esc($s) { [System.Security.SecurityElement]::Escape($s) }
(Get-Content packaging\msix\AppxManifest.xml -Raw) `
    -replace '\{\{NAME\}\}', (Esc $id.name) `
    -replace '\{\{PUBLISHER\}\}', (Esc $id.publisher) `
    -replace '\{\{PUBLISHER_DISPLAY_NAME\}\}', (Esc $id.publisherDisplayName) `
    -replace '\{\{DISPLAY_NAME\}\}', (Esc $id.displayName) `
    -replace '\{\{VERSION\}\}', $msixVersion |
    Set-Content "$layout\AppxManifest.xml" -Encoding utf8

# 6. Pack. makeappx checks the manifest against the schema.
$msix = "release\Manga-Translator-$version-x64.msix"
& "$tools\makeappx.exe" pack /d $layout /p $msix /o /h SHA256
if ($LASTEXITCODE) { throw 'makeappx failed' }

if ($TestSign) {
    $cert = Get-ChildItem Cert:\CurrentUser\My | Where-Object { $_.Subject -eq $id.publisher -and $_.NotAfter -gt (Get-Date) } |
        Select-Object -First 1
    if (-not $cert) {
        $cert = New-SelfSignedCertificate -Type Custom -Subject $id.publisher -KeyUsage DigitalSignature `
            -FriendlyName 'Manga Translator test package' -CertStoreLocation Cert:\CurrentUser\My `
            -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}')
    }
    & "$tools\signtool.exe" sign /fd SHA256 /sha1 $cert.Thumbprint $msix
    if ($LASTEXITCODE) { throw 'signtool failed' }
    Export-Certificate -Cert $cert -FilePath "release\msix-test-certificate.cer" | Out-Null
}

Get-Item $msix | ForEach-Object {
    '{0}  {1:N1} MB  version {2}  SHA-256 {3}' -f $_.Name, ($_.Length / 1MB), $msixVersion, (Get-FileHash $_.FullName).Hash
}
