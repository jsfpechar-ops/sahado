# POS Windows watchdog — keeps C:\POS\pos.exe running, handles planned
# restarts (exit code 42 from OTA updates or /admin restart), confirms new
# OTA versions only after verifying both /api/ready (SQLite + version) and /
# (cashier UI), and automatically rolls back + quarantines any failing version.
# A new version stays on trial for 3 days: 3 crashes also bring the old one back.
$ErrorActionPreference = "Continue"

$dir        = if ($PSScriptRoot) { $PSScriptRoot } else { "C:\POS" }
$exe        = Join-Path $dir "pos.exe"
$old        = Join-Path $dir "pos.exe.old"
$failed     = Join-Path $dir "pos.exe.failed"
$marker     = Join-Path $dir "update_pending.json"
$quarantine = Join-Path $dir "update_quarantine.json"
$trial      = Join-Path $dir "update_trial.json"
$logDir     = Join-Path $dir "logs"
$trialDays  = 3
$trialCrashes = 3
$log        = Join-Path $logDir "watchdog.log"

if (-not (Test-Path $logDir)) {
    New-Item -ItemType Directory -Path $logDir -Force | Out-Null
}

# Port pos.exe listens on. Same order as the app's emergency page: the port in
# config.toml, then the port of the last healthy start (last_listen_port), then 80.
function Get-PosPort([string]$baseDir) {
    $cfg = Join-Path $baseDir "config.toml"
    if (Test-Path $cfg) {
        try {
            $raw = Get-Content -LiteralPath $cfg -Raw
            if ($raw -match '(?ms)\[server\].*?^\s*port\s*=\s*(\d+)') {
                return [int]$Matches[1]
            }
        } catch {}
    }
    try {
        $remembered = Join-Path $baseDir "last_listen_port"
        if (Test-Path $remembered) {
            $port = [int]((Get-Content -LiteralPath $remembered -Raw).Trim())
            if ($port -gt 0 -and $port -le 65535) { return $port }
        }
    } catch {}
    return 80
}

# True only when a NEW pos.exe is already in place and not yet confirmed. The
# marker file also exists (swapped=false) while an update is merely downloaded.
function Test-SwappedUpdate {
    if (-not (Test-Path $marker)) { return $false }
    try {
        $m = Get-Content -LiteralPath $marker -Raw | ConvertFrom-Json
        return ($m.swapped -eq $true)
    } catch {
        return $false
    }
}

function Get-PosReadyInfo([int]$port) {
    try {
        $resp = Invoke-WebRequest -Uri "http://127.0.0.1:$port/api/ready" -UseBasicParsing -TimeoutSec 5
        if ($resp.StatusCode -ne 200) { return $null }
        $body = $resp.Content | ConvertFrom-Json
        if ($body.ok -eq $true -and $body.db -eq "ok") {
            return $body
        }
        # pos.exe shows its emergency page on purpose (damaged DB / config).
        # Keep it running so the shopkeeper can press "Obnovit poslední zálohu".
        # Never accept this while an update is waiting for confirmation.
        if ($body.recovery -eq $true -and -not (Test-SwappedUpdate)) {
            return $body
        }
        return $null
    } catch {
        # HTTP 503 during slow DB migration carries {"ok":false,"starting":true} (P1-4).
        try {
            $errResp = $_.Exception.Response
            if ($null -ne $errResp -and [int]$errResp.StatusCode -eq 503) {
                $reader = New-Object System.IO.StreamReader($errResp.GetResponseStream())
                $raw = $reader.ReadToEnd()
                $reader.Close()
                $body = $raw | ConvertFrom-Json
                if ($body.starting -eq $true) { return $body }
            }
        } catch {}
        return $null
    }
}

function Test-PosCashierPage([int]$port) {
    try {
        $resp = Invoke-WebRequest -Uri "http://127.0.0.1:$port/" -UseBasicParsing -TimeoutSec 5
        return ($resp.StatusCode -eq 200 -and $resp.Content.Length -gt 200)
    } catch {
        return $false
    }
}

function Test-PosReady([int]$port) {
    $info = Get-PosReadyInfo $port
    if ($null -eq $info) { return $false }
    return (Test-PosCashierPage $port)
}

function Add-QuarantinedVersion([string]$tag, [string]$reason) {
    if (-not $tag) { return }
    try {
        $tags = @()
        if (Test-Path $quarantine) {
            $existing = Get-Content -LiteralPath $quarantine -Raw | ConvertFrom-Json
            if ($existing.quarantined_tags) {
                $tags = @($existing.quarantined_tags)
            }
        }
        if ($tags -notcontains $tag) {
            $tags += $tag
        }
        $payload = @{
            quarantined_tags = $tags
            last_reason      = $reason
            updated_at       = (Get-Date).ToString("yyyy-MM-ddTHH:mm:ssK")
        } | ConvertTo-Json -Depth 4
        $tmp = "$quarantine.tmp"
        # UTF-8 WITHOUT byte-order mark (Set-Content -Encoding UTF8 would add one).
        [IO.File]::WriteAllText($tmp, $payload, (New-Object System.Text.UTF8Encoding($false)))
        Move-Item -LiteralPath $tmp -Destination $quarantine -Force
        Write-WatchdogLog "quarantined failed update version $tag ($reason)"
    } catch {
        Write-WatchdogLog "failed to write quarantine file: $($_.Exception.Message)"
    }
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

function Save-Trial([string]$tag, [string]$since, [int]$crashes) {
    try {
        $json = @{ tag = $tag; since = $since; crashes = $crashes } | ConvertTo-Json
        [IO.File]::WriteAllText($trial, $json, (New-Object System.Text.UTF8Encoding($false)))
    } catch {
        Write-WatchdogLog "failed to write trial file: $($_.Exception.Message)"
    }
}

# Counts a crash of a recently installed version. Returns its tag when it has
# crashed too often and the previous version should come back.
function Add-TrialCrash {
    if (-not (Test-Path $trial)) { return $null }
    try {
        $t = Get-Content -LiteralPath $trial -Raw | ConvertFrom-Json
        $since = [DateTime]::ParseExact([string]$t.since, "yyyy-MM-dd", [Globalization.CultureInfo]::InvariantCulture)
        if (((Get-Date).ToUniversalTime().Date - $since).TotalDays -ge $trialDays -or -not (Test-Path $old)) {
            Remove-Item -LiteralPath $trial -Force -ErrorAction SilentlyContinue
            return $null
        }
        $crashes = [int]$t.crashes + 1
        Save-Trial -tag ([string]$t.tag) -since ([string]$t.since) -crashes $crashes
        Write-WatchdogLog "new version $($t.tag) crashed ($crashes/$trialCrashes in its first $trialDays days)"
        if ($crashes -ge $trialCrashes) { return [string]$t.tag }
    } catch {
        Remove-Item -LiteralPath $trial -Force -ErrorAction SilentlyContinue
    }
    return $null
}

function Restore-PreviousVersion([string]$tag, [string]$reason) {
    if (Test-Path $failed) { Remove-Item -LiteralPath $failed -Force -ErrorAction SilentlyContinue }
    if (Test-Path $exe) { Move-Item -LiteralPath $exe -Destination $failed -Force }
    Move-Item -LiteralPath $old -Destination $exe -Force
    foreach ($f in @($marker, $trial)) { Remove-Item -LiteralPath $f -Force -ErrorAction SilentlyContinue }
    Add-QuarantinedVersion -tag $tag -reason $reason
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

    $port = Get-PosPort $dir
    $startedAt = Get-Date
    $code = -1
    $hungOnStart = $false
    try {
        $proc = Start-Process -FilePath $exe -ArgumentList "--service" -WorkingDirectory $dir -NoNewWindow -PassThru
        # Access .Handle so Windows PowerShell 5.1 always caches ExitCode after WaitForExit().
        $null = $proc.Handle

        # Wait up to 30s for HTTP to open. If /api/ready reports starting=true
        # (large DB migration), allow up to 600s for full readiness without killing
        # or rolling back a healthy slow start (P1-4).
        $readyInfo = $null
        $ready = $false
        $sawStarting = $false
        $deadline = (Get-Date).AddSeconds(30)
        $maxStartingDeadline = (Get-Date).AddSeconds(600)
        while (-not $proc.HasExited -and (Get-Date) -lt $deadline) {
            $info = Get-PosReadyInfo $port
            if ($null -ne $info) {
                if ($info.starting -eq $true) {
                    if (-not $sawStarting) {
                        $sawStarting = $true
                        Write-WatchdogLog "pos.exe (PID $($proc.Id)) is starting (database migration/check in progress); extending startup wait"
                    }
                    $nextDeadline = (Get-Date).AddSeconds(30)
                    if ($nextDeadline -gt $maxStartingDeadline) { $nextDeadline = $maxStartingDeadline }
                    if ($nextDeadline -gt $deadline) { $deadline = $nextDeadline }
                } elseif (Test-PosCashierPage $port) {
                    $readyInfo = $info
                    $ready = $true
                    break
                }
            }
            Start-Sleep -Seconds 2
        }

        if (-not $proc.HasExited -and -not $ready) {
            $hungOnStart = $true
            Write-WatchdogLog "pos.exe (PID $($proc.Id)) did not pass /api/ready + cashier UI check within 30s; terminating hung process"
            try { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue } catch {}
            $proc.WaitForExit(5000) | Out-Null
        } elseif (-not $proc.HasExited) {
            # External watchdog confirms any swapped OTA update ONLY once the new
            # version serves the cashier and passes SQLite readiness.
            if (Test-Path $marker) {
                try {
                    $m = Get-Content -LiteralPath $marker -Raw | ConvertFrom-Json
                    if ($m.swapped -eq $true) {
                        if ($readyInfo.version -eq $m.version) {
                            Remove-Item -LiteralPath $marker -Force -ErrorAction SilentlyContinue
                            Save-Trial -tag ([string]$m.tag) -since (Get-Date).ToUniversalTime().ToString("yyyy-MM-dd") -crashes 0
                            Write-WatchdogLog "confirmed OTA update to $($m.tag) (version $($readyInfo.version)) after /api/ready + cashier UI passed"
                        } elseif (-not (Test-Path $old)) {
                            # Write-ahead swapped=true marker left by a crash before cur->old rename
                            # (or already restored from pos.exe.old on startup): old binary is healthy.
                            Write-WatchdogLog "clearing stale write-ahead update marker for $($m.tag) (no pos.exe.old; running $($readyInfo.version))"
                            Remove-Item -LiteralPath $marker -Force -ErrorAction SilentlyContinue
                        } else {
                            Write-WatchdogLog "OTA version mismatch: marker expected $($m.version), /api/ready reported $($readyInfo.version); triggering rollback"
                            $hungOnStart = $true
                            try { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue } catch {}
                            $proc.WaitForExit(5000) | Out-Null
                        }
                    }
                } catch {
                    Write-WatchdogLog "update marker confirmation failed: $($_.Exception.Message)"
                }
            }

            # Ongoing liveness check: 3 consecutive readiness failures (~45s) restarts a frozen process.
            $missed = 0
            while (-not $proc.HasExited) {
                Start-Sleep -Seconds 15
                if ($proc.HasExited) { break }
                if (Test-PosReady $port) {
                    $missed = 0
                } else {
                    $missed++
                    Write-WatchdogLog "readiness probe /api/ready + / failed ($missed/3)"
                    if ($missed -ge 3) {
                        Write-WatchdogLog "pos.exe (PID $($proc.Id)) failed 3 consecutive readiness probes; restarting"
                        try { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue } catch {}
                        $proc.WaitForExit(5000) | Out-Null
                        break
                    }
                }
            }
        }

        if ($proc.HasExited) {
            $code = $proc.ExitCode
        }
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

    # If a freshly swapped OTA update crashed, hung, or failed verification
    # before watchdog confirmed it, automatically roll back AND quarantine it.
    $rolledBack = $false
    if (($hungOnStart -or $ranSecs -lt 30) -and (Test-Path $marker) -and (Test-Path $old)) {
        try {
            $m = Get-Content -LiteralPath $marker -Raw | ConvertFrom-Json
            if ($m.swapped -eq $true) {
                Write-WatchdogLog "pos.exe failed after ${ranSecs}s (code $code, hung=$hungOnStart) with pending swapped update $($m.tag); auto-rolling back to pos.exe.old"
                Restore-PreviousVersion -tag ([string]$m.tag) -reason "watchdog auto-rollback (code=$code, hung=$hungOnStart, ran=${ranSecs}s)"
                $rolledBack = $true
            }
        } catch {
            Write-WatchdogLog "auto-rollback check failed: $($_.Exception.Message)"
        }
    }

    # It started and was confirmed, but keeps crashing while the shop is selling.
    if (-not $rolledBack) {
        $badTag = Add-TrialCrash
        if ($badTag) {
            try {
                Write-WatchdogLog "new version $badTag keeps crashing; going back to pos.exe.old"
                Restore-PreviousVersion -tag $badTag -reason "crashed $trialCrashes times after installation"
                $rolledBack = $true
            } catch {
                Write-WatchdogLog "going back failed: $($_.Exception.Message)"
            }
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
