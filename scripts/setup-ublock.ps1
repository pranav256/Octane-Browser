param([ValidateSet('Original', 'Lite')][string]$Variant = 'Original')
$ErrorActionPreference = 'Stop'
$packages = @{
    Original = @{
        Version = '1.77.4'
        Url = 'https://github.com/gorhill/uBlock/releases/download/1.77.4/uBlock0_1.77.4.chromium.zip'
        Sha256 = 'fe5c6ed9c6edfaf0dce1cff875b2629f647be40b8ac571c1a5f8fece8d22e5c4'
    }
    Lite = @{
        Version = '2026.1214.1444'
        Url = 'https://github.com/uBlockOrigin/uBOL-home/releases/download/2026.1214.1444/uBOLite_2026.1214.1444.chromium.zip'
        Sha256 = '44d797ceb216896ee5bc61534f04fea7c147ab64b6fc216883499e92000c8fda'
    }
}
$package = $packages[$Variant]
$root = Join-Path $PSScriptRoot '../.runtime/ublock'
$archive = Join-Path $root "$Variant-$($package.Version).zip"
$destination = Join-Path $root "$Variant-$($package.Version)"
[IO.Directory]::CreateDirectory($root) | Out-Null
if (!(Test-Path -LiteralPath $archive)) {
    Invoke-WebRequest -Uri $package.Url -OutFile "$archive.partial" -TimeoutSec 120
    if ((Get-FileHash -LiteralPath "$archive.partial" -Algorithm SHA256).Hash.ToLowerInvariant() -ne $package.Sha256) {
        throw 'uBlock package checksum mismatch; installation refused.'
    }
    Move-Item -LiteralPath "$archive.partial" -Destination $archive
}
if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant() -ne $package.Sha256) {
    throw 'Cached uBlock package checksum mismatch.'
}
if (!(Test-Path -LiteralPath $destination)) { Expand-Archive -LiteralPath $archive -DestinationPath $destination }
$manifest = @(Get-ChildItem -LiteralPath $destination -Filter manifest.json -Recurse)
if ($manifest.Count -ne 1) { throw 'Expected exactly one extension manifest.' }
$metadata = Get-Content -LiteralPath $manifest[0].FullName -Raw | ConvertFrom-Json
[pscustomobject]@{ variant = $Variant; version = $package.Version; manifestVersion = $metadata.manifest_version; directory = $manifest[0].DirectoryName; archive = (Resolve-Path -LiteralPath $archive).Path } | ConvertTo-Json -Compress
