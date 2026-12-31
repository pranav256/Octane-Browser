# Run from the extracted x64 fixture with Windows PowerShell 5.1.
$ErrorActionPreference = 'Stop'
$manifest = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'manifest.json') -Raw | ConvertFrom-Json
$tempRoot = (Resolve-Path -LiteralPath ([IO.Path]::GetTempPath())).ProviderPath
$work = Join-Path $tempRoot ('volteia-form-' + [guid]::NewGuid())
$result = [ordered]@{
    started = [DateTimeOffset]::UtcNow.ToString('o')
    windows = [Environment]::OSVersion.Version.ToString()
    architecture = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
    manifest = (Get-FileHash -LiteralPath (Join-Path $PSScriptRoot 'manifest.json')).Hash
    checks = @()
    passed = $false
}

function Invoke-FormProbe([string]$Name, [string]$Arguments, [string[]]$Expected) {
    $start = New-Object System.Diagnostics.ProcessStartInfo
    $start.FileName = Join-Path $work $Name
    $start.Arguments = $Arguments
    $start.WorkingDirectory = $work
    $start.EnvironmentVariables['PATH'] = "$env:SystemRoot\System32;$env:SystemRoot"
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $child = [Diagnostics.Process]::Start($start)
    try {
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        if (!$child.WaitForExit(45000)) {
            $child.Kill()
            throw "$Name timed out"
        }
        if (!$stdout.Wait(5000) -or !$stderr.Wait(5000)) { throw "$Name output still open" }
        $result.checks += @{ name = $Name; exit = $child.ExitCode; output = $stdout.Result }
        if ($child.ExitCode -ne 0) { throw "$Name exited with $($child.ExitCode)" }
        foreach ($line in $Expected) {
            if (($stdout.Result -split "[`r`n]+") -cnotcontains $line) { throw "$Name did not report $line" }
        }
        Write-Output $stdout.Result.Trim()
    } finally {
        $child.Dispose()
    }
}

New-Item -ItemType Directory -Path $work | Out-Null
try {
    foreach ($file in $manifest.files) {
        if ($file.name -notmatch '^[a-zA-Z0-9_.+-]+\.(dll|exe)$') { throw 'Unexpected file name' }
        $copy = Join-Path $work $file.name
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot $file.name) -Destination $copy
        if ((Get-FileHash -LiteralPath $copy).Hash -ne $file.sha256) { throw "Hash mismatch for $($file.name)" }
    }
    foreach ($pattern in '*.dll', 'windows-form-probe.exe') {
        icacls.exe (Join-Path $work $pattern) /grant:r '*S-1-15-2-1:(RX)' | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "Cannot set read and execute permissions for $pattern" }
    }
    $marker = Join-Path $work 'broker-marker.txt'
    Set-Content -LiteralPath $marker -Value 'private fixture'
    $owner = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    icacls.exe $marker /grant:r "*$($owner):(F)" /inheritance:r | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Cannot restrict the marker to the current user' }
    $form = 'Query focused; GET /submit?other=&q=volteia; disabled click: no navigation for 500ms; native button click GET /button?confirm=yes; Button confirmed'
    $stale = 'Stale target rejected; fresh Continue activated; Confirmed'
    Invoke-FormProbe 'volteia-entry-native.exe' '--text-entry' @($form)
    Invoke-FormProbe 'volteia-entry-native.exe' '' @($stale)
    Invoke-FormProbe 'windows-form-probe.exe' ('"' + $marker + '"') @(
        'sandboxed=false ipc=single_process_servo_stale_rejected_fresh_confirmed_and_dropped',
        'sandboxed=true ipc=single_process_servo_stale_rejected_fresh_confirmed_and_dropped',
        'sandboxed=false ipc=single_process_servo_offline_form_confirmed_and_dropped',
        'sandboxed=true ipc=single_process_servo_offline_form_confirmed_and_dropped'
    )
    $lines = $result.checks[-1].output -split "[`r`n]+"
    foreach ($line in @(
        $form, $stale,
        'container_expected=0 container_observed=0 token_measured=1 child_exit=0',
        'container_expected=1 container_observed=1 token_measured=1 child_exit=0',
        'profile_cleanup=0x00000000'
    )) {
        if (@($lines -ceq $line).Count -ne 2) { throw "Expected two results for $line" }
    }
    $result.passed = $true
} catch {
    $result.error = $_.Exception.Message
    throw
} finally {
    $result.finished = [DateTimeOffset]::UtcNow.ToString('o')
    $receipt = Join-Path $PSScriptRoot ('form-result-' + [guid]::NewGuid() + '.json')
    $result | ConvertTo-Json -Depth 4 | Set-Content -Encoding UTF8 -LiteralPath $receipt
    Write-Output "Receipt saved to $receipt"
    if ((Resolve-Path -LiteralPath $work).ProviderPath -eq $work -and (Split-Path $work) -eq $tempRoot.TrimEnd('\')) {
        Remove-Item -LiteralPath $work -Recurse -Force
    }
}
