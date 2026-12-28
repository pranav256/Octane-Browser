$ErrorActionPreference = 'Stop'
$runner = Join-Path $PSScriptRoot 'run_clean_form.ps1'
$root = Join-Path ([IO.Path]::GetTempPath()) ('clean form test ' + [guid]::NewGuid())
$kit = Join-Path $root 'kit'
$zip = Join-Path $root 'kit.zip'
$out = Join-Path $root 'receipts'
Add-Type -AssemblyName System.IO.Compression.FileSystem

function New-Fixture([string]$Body) {
    Set-Content -LiteralPath (Join-Path $kit 'verify-windows-form.ps1') -Value $Body
    [IO.File]::Delete($zip)
    [IO.Compression.ZipFile]::CreateFromDirectory($kit, $zip)
    return (Get-FileHash -LiteralPath $zip).Hash.ToLowerInvariant()
}

function Expect-Failure([string]$Hash, [string]$Message) {
    try { & $runner $zip $Hash $out } catch {
        if ($_.Exception.Message -like $Message) { return }
        throw
    }
    throw "Expected failure: $Message"
}

$null = New-Item -ItemType Directory -Path $kit
try {
    $body = 'Set-Content -LiteralPath form-result-one.json -Value ($PSScriptRoot | ConvertTo-Json)'
    $hash = New-Fixture $body
    Expect-Failure ('0' * 64) 'Archive SHA256 mismatch*'
    if (Test-Path -LiteralPath $out) { throw 'Unexpected output on mismatch' }
    $first = & $runner $zip $hash $out
    $second = & $runner $zip $hash $out
    if ($first -eq $second) { throw 'Duplicate receipt path' }
    Expect-Failure (New-Fixture 'exit 0') 'Expected one receipt, found 0*'
    Expect-Failure (New-Fixture ($body + '; Copy-Item form-result-one.json form-result-two.json')) 'Expected one receipt, found 2*'
    Expect-Failure (New-Fixture ($body + '; exit 7')) 'Verifier exit 7.*'
    $files = @(Get-ChildItem -LiteralPath $out -File)
    if ($files.Count -ne 3) { throw 'Unexpected receipt count' }
    foreach ($file in $files) {
        $folder = Get-Content -LiteralPath $file.FullName -Raw | ConvertFrom-Json
        if (Test-Path -LiteralPath $folder) { throw 'Extraction directory left behind' }
    }
    'Synthetic clean form tests passed.'
} finally {
    Remove-Item -LiteralPath $root -Recurse -Force
}
