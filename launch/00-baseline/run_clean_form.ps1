param(
    [Parameter(Mandatory)][string]$ArchivePath,
    [Parameter(Mandatory)][ValidatePattern('\A[0-9a-fA-F]{64}\z')][string]$ExpectedSha256,
    [Parameter(Mandatory)][string]$ReceiptDirectory
)
$ErrorActionPreference = 'Stop'

function Get-LocalPath([string]$Path) {
    $full = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
    if ($full -notmatch '^[A-Za-z]:\\' -or [IO.DriveInfo]::new($full).DriveType -eq 'Network') {
        throw 'Use a local drive path.'
    }
    return $full
}

$archive = Get-LocalPath $ArchivePath
$output = Get-LocalPath $ReceiptDirectory
$temp = Get-LocalPath ([IO.Path]::GetTempPath())
$work = Join-Path $temp ('volteia-clean-' + [guid]::NewGuid())
$ps = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
Add-Type -AssemblyName System.IO.Compression.FileSystem

# Keep the archive read-locked from verification through extraction.
$stream = [IO.File]::OpenRead($archive)
try {
    if ((Get-FileHash -InputStream $stream -Algorithm SHA256).Hash -ne $ExpectedSha256) {
        throw 'Archive SHA256 mismatch.'
    }
    $null = New-Item -ItemType Directory -Path $work
    try {
        [IO.Compression.ZipFile]::ExtractToDirectory($archive, $work)
        $scriptPath = Join-Path $work 'verify-windows-form.ps1'
        if (![IO.File]::Exists($scriptPath)) { throw 'Missing kit verifier.' }
        if (Get-ChildItem -LiteralPath $work -Filter 'form-result-*.json' -Force) {
            throw 'Kit contains a preexisting receipt.'
        }
        Push-Location -LiteralPath $work
        try {
            & $ps -NoProfile -NonInteractive -File $scriptPath | Out-Null
            $code = $LASTEXITCODE
        } finally {
            Pop-Location
        }
        $results = @(Get-ChildItem -LiteralPath $work -Filter 'form-result-*.json' -File -Force)
        if ($results.Count -ne 1) { throw "Expected one receipt, found $($results.Count); verifier exit $code." }
        $null = [IO.Directory]::CreateDirectory($output)
        $destination = Join-Path $output ('form-result-' + [guid]::NewGuid() + '.json')
        [IO.File]::Copy($results[0].FullName, $destination, $false)
        if ($code -ne 0) { throw "Verifier exit $code. Receipt: $destination" }
        Write-Output $destination
    } finally {
        Remove-Item -LiteralPath $work -Recurse -Force
    }
} finally {
    $stream.Dispose()
}
