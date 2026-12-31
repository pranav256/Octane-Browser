#requires -Version 5.1
param(
    [Parameter(Mandatory)][string]$Archive,
    [Parameter(Mandatory)][string]$Receipt,
    [ValidateSet('Development', 'DisposableClean', IgnoreCase = $false)]
    [string]$Environment = 'Development',
    [Parameter(Mandatory)][ValidatePattern('\S')][string]$RunId
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3

# Pinned from production-app-release-stage-02.json. No adjacent manifest is trusted.
$expectedZip = '21274ced000bce9e0e29384125e6f0db1afaa3fbbdbb3f501b00d64cf063070f'
$expectedFiles = @{
    'msvcp140.dll' = '0f885b509a685d2bbfa652fed26b5fb31d88fbdab0a978c641d1c7b8aa460aa9'
    'volteia-browser.exe' = '9d819785980059dfeefa33d41b6f50a2faeb8655c97887147d904f72c4dd36ec'
    'vcruntime140.dll' = 'd5e4d9a3e835fa679450145d6a7d94e36573a509317111904d9b3712c30d9066'
    'vcruntime140_1.dll' = '1f2d41c4aa5db0bc33ebf7b66d72943a817d7ce6cbe880502a9403823633093f'
}
$expectedVersion = 'Volteia 0.1.0 (Servo checkout 4d4169d84d9ca1c19f6b915b41fc451aa44b5dda)'
$expectedTools = @(
    'browser_tabs', 'browser_read', 'browser_switch_tab', 'browser_navigate', 'browser_new_tab',
    'browser_click', 'browser_fill', 'browser_select', 'browser_scroll', 'browser_wait', 'browser_close_tab'
)

function Get-LocalPath([string]$Path) {
    $full = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
    if ($full -notmatch '^[A-Za-z]:\\' -or [IO.DriveInfo]::new($full).DriveType -eq 'Network') {
        throw 'Use a local drive path.'
    }
    return $full
}

function Read-Reply($Child, [string]$Id) {
    $line = $Child.StandardOutput.ReadLineAsync()
    if (!$line.Wait(15000)) { throw "MCP $Id timed out." }
    if ($line.Result -cnotmatch '^\{.*\}$') { throw "Missing or malformed MCP $Id reply." }
    $reply = ConvertFrom-Json -InputObject $line.Result
    if ($reply.PSObject.Properties['error'] -or $reply.jsonrpc -isnot [string] -or
        $reply.jsonrpc -cne '2.0' -or $reply.id -isnot [string] -or $reply.id -cne $Id -or
        $reply.result -isnot [pscustomobject]) { throw "Invalid MCP $Id reply." }
    return $reply.result
}

function Invoke-Probe([string]$Flag) {
    $start = [Diagnostics.ProcessStartInfo]::new((Join-Path $work 'volteia-browser.exe'), $Flag)
    $start.UseShellExecute = $false
    $start.WorkingDirectory = $work
    $start.EnvironmentVariables['PATH'] = "$env:SystemRoot\System32;$env:SystemRoot"
    $start.EnvironmentVariables['VOLTEIA_PROFILE_DIR'] = $profileDir
    $start.RedirectStandardInput = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.StandardOutputEncoding = [Text.UTF8Encoding]::new($false, $true)
    $child = [Diagnostics.Process]::Start($start)
    try {
        $stderr = $child.StandardError.ReadToEndAsync()
        if ($Flag -eq '--mcp') {
            $child.StandardInput.WriteLine('{"jsonrpc":"2.0","id":"init","method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"release-probe","version":"1"}}}')
            $init = Read-Reply $child 'init'
            if ($init.protocolVersion -cne '2025-06-18' -or $init.serverInfo.name -cne 'volteia-browser' -or
                $init.serverInfo.version -cne '0.1.0' -or $init.capabilities.tools -isnot [pscustomobject]) {
                throw 'Unexpected MCP server identity or capabilities.'
            }
            $child.StandardInput.WriteLine('{"jsonrpc":"2.0","method":"notifications/initialized"}')
            $child.StandardInput.WriteLine('{"jsonrpc":"2.0","id":"list","method":"tools/list"}')
            $list = Read-Reply $child 'list'
        }
        $child.StandardInput.Close()
        $stdout = $child.StandardOutput.ReadToEndAsync()
        if (!$child.WaitForExit(15000) -or !$stdout.Wait(5000) -or !$stderr.Wait(5000)) {
            throw "$Flag timed out."
        }
        if ($child.ExitCode -ne 0 -or $stderr.Result.Length) { throw "$Flag failed (exit $($child.ExitCode))." }
        if (Test-Path -LiteralPath $profileDir) { throw "$Flag created a profile." }
        if ($Flag -eq '--version') {
            $version = $stdout.Result -replace '\r?\n\z', ''
            if ($version -cne $expectedVersion) { throw 'Unexpected Volteia version.' }
            return $version
        }
        if ($stdout.Result.Length -or $list.tools -isnot [array] -or $list.tools.Count -ne $expectedTools.Count) {
            throw 'Unexpected MCP output or tool count.'
        }
        for ($i = 0; $i -lt $expectedTools.Count; $i++) {
            $tool = $list.tools[$i]
            if ($tool.name -isnot [string] -or $tool.name -cne $expectedTools[$i] -or $tool.inputSchema.type -cne 'object') {
                throw "Unexpected MCP tool at index $i."
            }
            $tool.name
        }
    } finally {
        if (!$child.HasExited) { $child.Kill(); $null = $child.WaitForExit(5000) }
        $child.Dispose()
    }
}

if ([Environment]::OSVersion.Platform -ne 'Win32NT' -or ![Environment]::Is64BitProcess -or
    $env:PROCESSOR_ARCHITECTURE -ne 'AMD64') { throw 'Run in x64 PowerShell on Windows x64.' }
$Archive = Get-LocalPath $Archive
$Receipt = Get-LocalPath $Receipt
if (Test-Path -LiteralPath $Receipt) { throw 'Choose a new receipt path.' }
$runnerHash = (Get-FileHash -LiteralPath $PSCommandPath -Algorithm SHA256).Hash.ToLowerInvariant()
$work = Join-Path (Get-LocalPath ([IO.Path]::GetTempPath())) ('volteia-release-' + [guid]::NewGuid())
$profileDir = Join-Path $work 'profile'
$files = @{}
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$null = New-Item -ItemType Directory -Path $work
try {
    # Hash and unpack from the same locked stream.
    $stream = [IO.File]::OpenRead($Archive)
    try {
        $zipHash = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($zipHash -cne $expectedZip) { throw 'Archive SHA256 mismatch.' }
        $stream.Position = 0
        $zip = [IO.Compression.ZipArchive]::new($stream, [IO.Compression.ZipArchiveMode]::Read)
        try {
            if ($zip.Entries.Count -ne $expectedFiles.Count) { throw 'Unexpected file count.' }
            foreach ($entry in $zip.Entries) {
                $name = $entry.FullName
                if ($expectedFiles.Keys -cnotcontains $name -or $files.ContainsKey($name)) { throw 'Unexpected or duplicate ZIP entry.' }
                $path = Join-Path $work $name
                [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $path)
                $files[$name] = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
                if ($files[$name] -cne $expectedFiles[$name]) { throw "SHA256 mismatch: $name" }
            }
        } finally { $zip.Dispose() }
    } finally { $stream.Dispose() }
    $version = Invoke-Probe '--version'
    $tools = @(Invoke-Probe '--mcp')
} finally { Remove-Item -LiteralPath $work -Recurse -Force }

$json = [ordered]@{
    schema = 1
    environment = $Environment
    run_id = $RunId
    windows_version = [Environment]::OSVersion.Version.ToString()
    architecture = 'AMD64'
    archive_sha256 = $zipHash
    files = $files
    version = $version
    tools = $tools
    profile_created = $false
    version_exit = 0
    mcp_exit = 0
    runner_sha256 = $runnerHash
    completed_utc = [DateTime]::UtcNow.ToString('o')
} | ConvertTo-Json -Depth 4
$bytes = [Text.Encoding]::UTF8.GetBytes($json)
$output = [IO.File]::Open($Receipt, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
try { $output.Write($bytes, 0, $bytes.Length) } finally { $output.Dispose() }
