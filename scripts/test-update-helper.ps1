$ErrorActionPreference = 'Stop'
$parentDir = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
$root = Join-Path $parentDir ('sniptext-update-test-' + [Guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($root)
$script = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'update-helper.ps1'))
$encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($script))
$powershell = Join-Path $env:SystemRoot 'System32/WindowsPowerShell/v1.0/powershell.exe'
$csc = Join-Path $env:SystemRoot 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
$source = @'
using System;
using System.IO;
using System.Threading;
class App {
    static int Main(string[] args) {
        if (args.Length == 1) {
            using (var stop = EventWaitHandle.OpenExisting(args[0])) stop.WaitOne(30000);
            return 0;
        }
        string root = AppDomain.CurrentDomain.BaseDirectory;
#if GOOD
        File.WriteAllText(Path.Combine(root, "started-new"), "yes");
        using (var ready = EventWaitHandle.OpenExisting(Environment.GetEnvironmentVariable("SNIPTEXT_READY_EVENT"))) ready.Set();
        return 0;
#elif BAD
        File.WriteAllText(Path.Combine(root, "started-bad"), "yes");
        return 7;
#else
        File.WriteAllText(Path.Combine(root, "restored-old"), Environment.GetEnvironmentVariable("SNIPTEXT_REJECTED_UPDATE"));
        return 0;
#endif
    }
}
'@
function Start-TestProcess($file, $arguments, $cwd, $vars) {
    $info = New-Object Diagnostics.ProcessStartInfo
    $info.FileName = $file
    $info.Arguments = $arguments
    $info.WorkingDirectory = $cwd
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    foreach ($key in $vars.Keys) { $info.EnvironmentVariables[$key] = $vars[$key] }
    return [Diagnostics.Process]::Start($info)
}
try {
    $sourcePath = Join-Path $root 'fixture.cs'
    [IO.File]::WriteAllText($sourcePath, $source)
    foreach ($variant in @('OLD','GOOD','BAD')) {
        $binary = Join-Path $root "$variant.exe"
        & $csc /nologo /platform:x64 "/define:$variant" "/out:$binary" $sourcePath
        if ($LASTEXITCODE -ne 0) { throw 'Fixture compilation failed.' }
    }
    foreach ($scenario in @('success','rollback','tampered')) {
        $dir = Join-Path $root $scenario
        [void][IO.Directory]::CreateDirectory($dir)
        $target = Join-Path $dir 'SnipText.exe'
        $stage = Join-Path $dir 'sniptext-update-123-abc-0.staged'
        Copy-Item -LiteralPath (Join-Path $root 'OLD.exe') -Destination $target
        $candidate = if ($scenario -eq 'rollback') { 'BAD.exe' } else { 'GOOD.exe' }
        Copy-Item -LiteralPath (Join-Path $root $candidate) -Destination $stage
        $digest = (Get-FileHash -LiteralPath $stage).Hash.ToLowerInvariant()
        $handoffName = 'Local\SnipText-prepare-' + [Guid]::NewGuid().ToString('N')
        $stopName = 'Local\SnipText-test-' + [Guid]::NewGuid().ToString('N')
        $handoff = New-Object Threading.EventWaitHandle($false, [Threading.EventResetMode]::ManualReset, $handoffName)
        $stop = New-Object Threading.EventWaitHandle($false, [Threading.EventResetMode]::ManualReset, $stopName)
        $old = Start-TestProcess $target $stopName $dir @{}
        $helper = $null
        try {
            $localData = Join-Path $dir 'local-state'
            $vars = @{
                LOCALAPPDATA = $localData; SNIPTEXT_PREPARE_EVENT = $handoffName
                SNIPTEXT_UPDATE_STAGE = $stage; SNIPTEXT_UPDATE_TARGET = $target
                SNIPTEXT_UPDATE_DIGEST = $digest; SNIPTEXT_UPDATE_PARENT = $old.Id.ToString()
                SNIPTEXT_UPDATE_VERSION = '1.2.3'
            }
            if ($scenario -eq 'tampered') { $vars.SNIPTEXT_UPDATE_DIGEST = '0' * 64 }
            $helper = Start-TestProcess $powershell "-NoProfile -NonInteractive -EncodedCommand $encoded" $dir $vars
            if ($scenario -ne 'tampered') {
                if (-not $handoff.WaitOne(10000)) {
                    $logPath = Join-Path $localData 'SnipText/last-update.log'
                    if (Test-Path -LiteralPath $logPath) { throw [IO.File]::ReadAllText($logPath) }
                    throw "No handoff signal (helper exited: $($helper.HasExited), old exited: $($old.HasExited))."
                }
                [void]$stop.Set()
            }
            if (-not $helper.WaitForExit(15000)) { throw 'Update helper timed out.' }
            $log = [IO.File]::ReadAllText((Join-Path $localData 'SnipText/last-update.log'))
            if ($scenario -eq 'success') {
                if ($helper.ExitCode -ne 0 -or -not (Test-Path -LiteralPath (Join-Path $dir 'started-new'))) { throw $log }
                if ((Get-FileHash $target).Hash -ne $digest) { throw 'New binary missing.' }
            } else {
                if ($helper.ExitCode -eq 0 -or (Get-FileHash $target).Hash -ne (Get-FileHash (Join-Path $root 'OLD.exe')).Hash) { throw $log }
                if ($scenario -eq 'rollback') {
                    $marker = Join-Path $dir 'restored-old'
                    for ($n = 0; $n -lt 20 -and -not [IO.File]::Exists($marker); $n++) { Start-Sleep -Milliseconds 100 }
                    if (-not [IO.File]::Exists($marker) -or [IO.File]::ReadAllText($marker) -ne $digest) { throw $log }
                } elseif ($old.HasExited -or $handoff.WaitOne(0)) { throw $log }
            }
            if ([IO.File]::Exists($stage) -or [IO.File]::Exists("$stage.bak")) { throw 'Staging files remain.' }
            Write-Output "$scenario passed"
        } finally {
            [void]$stop.Set()
            [void]$old.WaitForExit(2000)
            if ($helper -and -not $helper.HasExited) { $helper.Kill(); [void]$helper.WaitForExit(2000) }
            $stop.Dispose()
            $handoff.Dispose()
        }
    }
} finally {
    $resolved = [IO.Path]::GetFullPath($root)
    if ([IO.Path]::GetDirectoryName($resolved) -eq $parentDir.TrimEnd('\') -and
        [IO.Path]::GetFileName($resolved) -match '^sniptext-update-test-[a-f0-9]{32}$') {
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}
