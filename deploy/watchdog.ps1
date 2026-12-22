# POS Windows watchdog — keeps C:\POS\pos.exe running, handles planned
# restarts (exit code 42 from OTA updates or /admin restart), and
# automatically rolls back to pos.exe.old if a freshly swapped update
# crashes on startup.
$ErrorActionPreference = "Continue"

$dir    = if ($PSScriptRoot) { $PSScriptRoot } else { "C:\POS" }
$exe    = Join-Path $dir "pos.exe"
$old    = Join-Path $dir "pos.exe.old"
$failed = Join-Path $dir "pos.exe.failed"
$marker = Join-Path $dir "update_pending.json"
$logDir = Join-Path $dir "logs"
$log    = Join-Path $logDir "watchdog.log"

if (-not (Test-Path $logDir)) {
    New-Item -ItemType Directory -Path $logDir -Force | Out-Null
}

function Write-WatchdogLog([string]$msg) {
    try {
        if ((Test-Path $log) -and ((Get-Item $log).Length -gt 524288)) {
            $prev = Join-Path $logDir "watchdog.1.log"
            if (Test-Path $prev) { Remove-Item -LiteralPath $prev -Force -ErrorAction SilentlyContinue }
            Move-Item -LiteralPath $log -Destination $prev -Force -ErrorAction SilentlyContinue
        }
        $ts = (Get-Date).ToString("yyyy-MM-ddTHH:mm:ssK")
        Add-Content -LiteralPath $log -Value "$ts [watchdog] $msg" -Encoding UTF8
    } catch {}
}

Write-WatchdogLog "watchdog started (dir=$dir)"
$backoff = 5

while ($true) {
    if (-not (Test-Path $exe)) {
        if (Test-Path $old) {
            Write-WatchdogLog "pos.exe missing; restoring from pos.exe.old"
            Move-Item -LiteralPath $old -Destination $exe -Force -ErrorAction SilentlyContinue
        } else {
            Write-WatchdogLog "pos.exe missing and no pos.exe.old; waiting 10s"
            Start-Sleep -Seconds 10
            continue
        }
    }

    $startedAt = Get-Date
    $code = -1
    try {
        $proc = Start-Process -FilePath $exe -ArgumentList "--service" -WorkingDirectory $dir -NoNewWindow -PassThru
        # Access .Handle so Windows PowerShell 5.1 always caches ExitCode after WaitForExit().
        $null = $proc.Handle
        $proc.WaitForExit()
        $code = $proc.ExitCode
    } catch {
        Write-WatchdogLog "failed to start pos.exe: $($_.Exception.Message)"
    }

    $ranSecs = [int]((Get-Date) - $startedAt).TotalSeconds

    if ($code -eq 42) {
        $backoff = 5
        Write-WatchdogLog "pos.exe exited 42 (planned restart / OTA update) after ${ranSecs}s; restarting in 2s"
        Start-Sleep -Seconds 2
        continue
    }

    # If a freshly swapped OTA update crashed within 30s before clearing
    # update_pending.json, automatically roll back to pos.exe.old.
    $rolledBack = $false
    if ($ranSecs -lt 30 -and (Test-Path $marker) -and (Test-Path $old)) {
        try {
            $m = Get-Content -LiteralPath $marker -Raw | ConvertFrom-Json
            if ($m.swapped -eq $true) {
                Write-WatchdogLog "pos.exe crashed after ${ranSecs}s (code $code) with pending swapped update $($m.tag); auto-rolling back to pos.exe.old"
                if (Test-Path $failed) { Remove-Item -LiteralPath $failed -Force -ErrorAction SilentlyContinue }
                if (Test-Path $exe) { Move-Item -LiteralPath $exe -Destination $failed -Force }
                Move-Item -LiteralPath $old -Destination $exe -Force
                Remove-Item -LiteralPath $marker -Force -ErrorAction SilentlyContinue
                $rolledBack = $true
            }
        } catch {
            Write-WatchdogLog "auto-rollback check failed: $($_.Exception.Message)"
        }
    }

    if ($rolledBack) {
        $backoff = 5
        Start-Sleep -Seconds 2
        continue
    }

    if ($ranSecs -ge 60) { $backoff = 5 }
    Write-WatchdogLog "pos.exe exited with code $code after ${ranSecs}s; restarting in ${backoff}s"
    Start-Sleep -Seconds $backoff
    $backoff = [Math]::Min($backoff * 2, 30)
}
