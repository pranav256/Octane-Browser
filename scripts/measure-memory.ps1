param(
    [int]$RootProcess = 0,
    [ValidateRange(1, 20)][int]$Samples = 3,
    [ValidateRange(100, 10000)][int]$IntervalMilliseconds = 1000,
    [string]$OutputFile,
    [string]$RuntimeVersion
)
$ErrorActionPreference = 'Stop'
$inventory = @(Get-CimInstance Win32_Process)
if (-not $RootProcess) {
    $candidates = @($inventory | Where-Object { $_.Name -eq 'volteia-browser.exe' -and $_.CommandLine -notmatch '--mcp' })
    if ($candidates.Count -ne 1) { throw 'Select the running browser with -RootProcess <PID>; no single Volteia window was found.' }
    $RootProcess = [int]$candidates[0].ProcessId
}
$root = $inventory | Where-Object ProcessId -eq $RootProcess | Select-Object -First 1
if (-not $root) { throw 'The selected process is not running.' }
$readings = @()
for ($sample = 0; $sample -lt $Samples; $sample++) {
    if ($sample) { Start-Sleep -Milliseconds $IntervalMilliseconds }
    $inventory = @(Get-CimInstance Win32_Process)
    $currentRoot = $inventory | Where-Object ProcessId -eq $RootProcess | Select-Object -First 1
    if (-not $currentRoot -or $currentRoot.CreationDate -ne $root.CreationDate) { throw 'The selected process ended during measurement.' }
    $ids = [Collections.Generic.HashSet[int]]::new()
    [void]$ids.Add($RootProcess)
    do {
        $added = $false
        foreach ($item in $inventory) {
            if ([int]$item.ProcessId -ne $PID -and $ids.Contains([int]$item.ParentProcessId) -and $item.CreationDate -ge $root.CreationDate) {
                if ($ids.Add([int]$item.ProcessId)) { $added = $true }
            }
        }
    } while ($added)
    $perf = @(Get-CimInstance Win32_PerfFormattedData_PerfProc_Process | Where-Object { $ids.Contains([int]$_.IDProcess) })
    $processes = @()
    foreach ($item in $inventory | Where-Object { $ids.Contains([int]$_.ProcessId) }) {
        try {
            $process = Get-Process -Id $item.ProcessId -ErrorAction Stop
            $process.Refresh()
            if (-not $runtimeVersion -and $item.Name -eq 'msedgewebview2.exe') { $runtimeVersion = $process.MainModule.FileVersionInfo.FileVersion }
            $private = $perf | Where-Object IDProcess -eq $item.ProcessId | Select-Object -First 1
            $processes += [pscustomobject]@{ id = [int]$item.ProcessId; parent = [int]$item.ParentProcessId; name = $item.Name; contentProcess = $item.CommandLine -match '--content-process'; privateWorkingSet = if ($private) { [long]$private.WorkingSetPrivate } else { $null }; workingSet = $process.WorkingSet64; committed = $process.PrivateMemorySize64 }
        } catch [Microsoft.PowerShell.Commands.ProcessCommandException] { }
    }
    $readings += [pscustomobject]@{
        sample = $sample + 1
        processCount = $processes.Count
        privateWorkingSetMiB = if (@($processes | Where-Object { $null -eq $_.privateWorkingSet }).Count) { $null } else { [math]::Round(($processes | Measure-Object privateWorkingSet -Sum).Sum / 1MB, 2) }
        workingSetMiB = [math]::Round(($processes | Measure-Object workingSet -Sum).Sum / 1MB, 2)
        privateCommittedMiB = [math]::Round(($processes | Measure-Object committed -Sum).Sum / 1MB, 2)
        processes = $processes
    }
}
$report = [ordered]@{
    application = $root.Name
    rootProcess = $RootProcess
    scope = 'Root application and all current descendants; excludes this measurement helper and its descendants, unrelated browsers and MCP clients.'
    runtimeVersion = $runtimeVersion
    osVersion = [Environment]::OSVersion.VersionString
    logicalProcessors = [Environment]::ProcessorCount
    intervalMilliseconds = $IntervalMilliseconds
    samples = $readings
    limitations = 'Total working set can count shared pages more than once. Private committed bytes are not physical RAM. Short samples on local fixtures do not establish real-site or long-session usage.'
}
$json = $report | ConvertTo-Json -Depth 6 -Compress
if ($OutputFile) { [IO.File]::WriteAllText([IO.Path]::GetFullPath($OutputFile), $json, [Text.UTF8Encoding]::new($false)) }
Write-Output $json
