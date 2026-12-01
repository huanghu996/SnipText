# Embedded in the desktop binary. Paths are passed as environment values.
$ErrorActionPreference = 'Stop'
$target = [IO.Path]::GetFullPath($env:SNIPTEXT_UPDATE_TARGET)
$stage = [IO.Path]::GetFullPath($env:SNIPTEXT_UPDATE_STAGE)
$expected = $env:SNIPTEXT_UPDATE_DIGEST
if ([IO.Path]::GetDirectoryName($target) -ne [IO.Path]::GetDirectoryName($stage) -or
    [IO.Path]::GetFileName($stage) -notmatch '^sniptext-update-[a-f0-9-]+\.staged$' -or
    $expected -notmatch '^[a-f0-9]{64}$') { exit 2 }
$backup = "$stage.bak"
$prepare = $null
$ready = $null
$newProcess = $null
$parentExited = $false
$committed = $false

function Write-UpdateLog([string]$message) {
    try {
        $dir = Join-Path $env:LOCALAPPDATA 'SnipText'
        [void][IO.Directory]::CreateDirectory($dir)
        [IO.File]::WriteAllText((Join-Path $dir 'last-update.log'), "$(Get-Date -Format o) $message")
    } catch { }
}

function Verify-Stage {
    $stream = [IO.File]::OpenRead($stage)
    $hash = [Security.Cryptography.SHA256]::Create()
    try { $actual = [BitConverter]::ToString($hash.ComputeHash($stream)).Replace('-', '') }
    finally { $stream.Dispose(); $hash.Dispose() }
    if ($actual -ne $expected) { throw 'Update SHA-256 mismatch.' }
}

function Start-App([string]$readyName) {
    $info = [Diagnostics.ProcessStartInfo]::new()
    $info.FileName = $target
    $info.WorkingDirectory = [IO.Path]::GetDirectoryName($target)
    $info.UseShellExecute = $false
    foreach ($name in @('SNIPTEXT_UPDATE_TARGET','SNIPTEXT_UPDATE_STAGE','SNIPTEXT_UPDATE_DIGEST',
        'SNIPTEXT_UPDATE_PARENT','SNIPTEXT_UPDATE_VERSION','SNIPTEXT_PREPARE_EVENT',
        'SNIPTEXT_READY_EVENT','SNIPTEXT_EXPECT_VERSION','SNIPTEXT_REJECTED_UPDATE')) {
        $info.EnvironmentVariables.Remove($name)
    }
    if ($readyName) {
        $info.EnvironmentVariables['SNIPTEXT_READY_EVENT'] = $readyName
        $info.EnvironmentVariables['SNIPTEXT_EXPECT_VERSION'] = $env:SNIPTEXT_UPDATE_VERSION
    } else {
        # If a bad release is rolled back, keep the old instance from immediately
        # downloading it again during its normal startup check.
        $info.EnvironmentVariables['SNIPTEXT_REJECTED_UPDATE'] = $expected
    }
    return [Diagnostics.Process]::Start($info)
}

try {
    if ([IO.File]::Exists($backup)) { throw 'Update backup name already in use.' }
    Verify-Stage
    $prepare = [Threading.EventWaitHandle]::OpenExisting($env:SNIPTEXT_PREPARE_EVENT)
    $parent = [Diagnostics.Process]::GetProcessById([int]$env:SNIPTEXT_UPDATE_PARENT)
    # Acquire the parent process handle before signalling so PID reuse is harmless.
    [void]$parent.Handle
    if ([IO.Path]::GetFullPath($parent.MainModule.FileName) -ne $target) { throw 'Running application path changed.' }
    [void]$prepare.Set()
    if (-not $parent.WaitForExit(90000)) { throw 'The running application did not exit.' }
    $parentExited = $true
    Verify-Stage
    $readyName = 'Local\SnipText-ready-' + [Guid]::NewGuid().ToString('N')
    $ready = [Threading.EventWaitHandle]::new($false, [Threading.EventResetMode]::ManualReset, $readyName)
    # Built-in backup and replacement on the same volume preserve the previous
    # binary and its ACL. Transient antivirus locks can outlive the process.
    for ($attempt = 0; ; $attempt++) {
        try {
            [IO.File]::Replace($stage, $target, $backup, $true)
            break
        } catch [IO.IOException] {
            if ($attempt -ge 9 -or [IO.File]::Exists($backup)) { throw }
            [Threading.Thread]::Sleep(350)
        }
    }
    $newProcess = Start-App $readyName
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while (-not $ready.WaitOne(200)) {
        if ($newProcess.HasExited) { throw 'The new application exited before initialization.' }
        if ($timer.Elapsed.TotalSeconds -ge 45) { throw 'The new application did not confirm startup.' }
    }
    $committed = $true
    Write-UpdateLog "Installed $env:SNIPTEXT_UPDATE_VERSION."
    [IO.File]::Delete($backup)
} catch {
    $message = $_.Exception.Message
    if ($parentExited -and -not $committed) {
        try {
            if ($newProcess -and -not $newProcess.HasExited) {
                $newProcess.Kill()
                if (-not $newProcess.WaitForExit(10000)) { throw 'Failed to stop the new application.' }
            }
            if ([IO.File]::Exists($backup)) {
                if ([IO.File]::Exists($target)) {
                    [IO.File]::Replace($backup, $target, [System.Management.Automation.Language.NullString]::Value, $true)
                } else {
                    [IO.File]::Move($backup, $target)
                }
            }
            [void](Start-App '')
            $message += ' Previous version restarted.'
        } catch {
            $message += " Recovery failed: $($_.Exception.Message) Previous binary, if present: $backup"
        }
    }
    Write-UpdateLog $message
    exit 1
} finally {
    if ($prepare) { $prepare.Dispose() }
    if ($ready) { $ready.Dispose() }
    if ([IO.File]::Exists($stage)) {
        try { [IO.File]::Delete($stage) } catch { }
    }
}
