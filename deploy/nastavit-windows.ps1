# Nastavení Windows pro pokladnu — spouští se z USB flash disku.
# Dvakrát klikněte na NASTAVIT-WINDOWS.cmd (leží vedle tohoto souboru).
#
# Sets up Windows for the register. Standalone: needs no other file, works from any
# drive and can be run again at any time. No PIN, no password, no lock screen for the
# shop. BIOS, BitLocker and C:\POS permissions are never touched.
#
#   -Rezim Novy        new PC: account "Pokladna" without a password, signs in by itself
#   -Rezim Stavajici   PC in use: keeps the account and the way of signing in
#   -Zkouska           only shows what would change, changes nothing
param(
    [ValidateSet("", "Novy", "Stavajici")] [string]$Rezim = "",
    [switch]$Zkouska
)
$ErrorActionPreference = "Stop"

$account     = "Pokladna"
$accountMark = "Pokladna bez hesla (nastavit-windows)"
$HKLM        = "Registry::HKEY_LOCAL_MACHINE"
$script:log      = New-Object System.Collections.Generic.List[string]
$script:problems = New-Object System.Collections.Generic.List[string]
$script:todo     = New-Object System.Collections.Generic.List[string]

function Add-Log([string]$text) { $script:log.Add($text) }

# One failed step must not stop the others; it is listed at the end.
function Invoke-Step([string]$name, [scriptblock]$body) {
    Add-Log "== $name"
    try {
        & $body
        Write-Host "  [OK]    $name" -ForegroundColor Green
    } catch {
        Write-Host "  [CHYBA] $name - $($_.Exception.Message)" -ForegroundColor Red
        Add-Log "   CHYBA: $($_.Exception.Message)"
        $script:problems.Add("$name - $($_.Exception.Message)")
    }
}

function Invoke-Change([string]$what, [scriptblock]$body) {
    Add-Log "   $what"
    if (-not $Zkouska) { & $body | Out-Null }
}

# The old value goes to the log, so every change can be taken back by hand.
function Set-Reg([string]$path, [string]$name, $value, [string]$type = "DWord") {
    $old = "(nebylo)"
    try {
        $item = Get-ItemProperty -LiteralPath $path -Name $name -ErrorAction Stop
        $old = [string]$item.$name
    } catch { $old = "(nebylo)" }
    Add-Log "   $path | $name = $value | dříve: $old"
    if ($Zkouska) { return }
    if (-not (Test-Path -LiteralPath $path)) { New-Item -Path $path -Force | Out-Null }
    New-ItemProperty -LiteralPath $path -Name $name -Value $value -PropertyType $type -Force | Out-Null
}

function Invoke-Native([string]$file, [string[]]$arguments) {
    Add-Log "   $file $($arguments -join ' ')"
    if ($Zkouska) { return }
    # Windows PowerShell turns stderr of a program into an exception under "Stop".
    $ErrorActionPreference = "Continue"
    $out = & $file @arguments 2>&1 | Out-String
    if ($LASTEXITCODE -ne 0) { throw "$file $($arguments -join ' '): $($out.Trim())" }
}

# --- start -----------------------------------------------------------------

if (-not $Zkouska) {
    $me = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        $again = "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`""
        if ($Rezim) { $again += " -Rezim $Rezim" }
        Start-Process -FilePath "powershell.exe" -Verb RunAs -ArgumentList $again
        exit 0
    }
}

Write-Host ""
Write-Host "NASTAVENÍ WINDOWS PRO POKLADNU" -ForegroundColor Cyan
if ($Zkouska) { Write-Host "Zkouška: nic se nezmění." -ForegroundColor Yellow }
Write-Host ""

while (-not $Rezim) {
    Write-Host "  1 = NOVÝ počítač (vytvoří účet Pokladna bez hesla, přihlásí se sám)"
    Write-Host "  2 = POUŽÍVANÝ počítač (účet a přihlašování zůstanou, jak jsou)"
    Write-Host "  0 = konec"
    switch ((Read-Host "Vyberte").Trim()) {
        "1" { $Rezim = "Novy" }
        "2" { $Rezim = "Stavajici" }
        "0" { exit 0 }
    }
}
Write-Host ""

# --- whole computer ---------------------------------------------------------

Invoke-Step "Počítač ani obrazovka neusínají" {
    foreach ($t in @("monitor-timeout", "standby-timeout", "disk-timeout")) {
        # Both: a UPS connected by USB makes Windows think it runs on a battery.
        Invoke-Native "powercfg.exe" @("/change", "$t-ac", "0")
        Invoke-Native "powercfg.exe" @("/change", "$t-dc", "0")
    }
    # Also ends "fast startup", so printer drivers start clean every morning.
    Set-Reg "$HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Power" "HiberbootEnabled" 0
    Invoke-Native "powercfg.exe" @("/hibernate", "off")
}

Invoke-Step "Tlačítko na počítači ho správně vypne" {
    foreach ($set in @("/setacvalueindex", "/setdcvalueindex")) {
        Invoke-Native "powercfg.exe" @($set, "SCHEME_CURRENT", "SUB_BUTTONS", "PBUTTONACTION", "3")
    }
    Invoke-Native "powercfg.exe" @("/setactive", "SCHEME_CURRENT")
}

Invoke-Step "USB tiskárna a čtečka neusínají" {
    foreach ($set in @("/setacvalueindex", "/setdcvalueindex")) {
        Invoke-Native "powercfg.exe" @($set, "SCHEME_CURRENT", "2a737441-1930-4402-8d77-b2bebba308a3", "48e6b7a6-50f5-4782-a5d4-53bb8f07e226", "0")
    }
    Invoke-Native "powercfg.exe" @("/setactive", "SCHEME_CURRENT")
    Invoke-Change "vypnout úsporný režim USB rozbočovačů a síťových karet" {
        $ids = @(Get-PnpDevice -Class USB, Net, Ports -PresentOnly -ErrorAction SilentlyContinue | ForEach-Object { $_.InstanceId })
        $devices = Get-CimInstance -Namespace "root\wmi" -ClassName MSPower_DeviceEnable -ErrorAction SilentlyContinue
        foreach ($d in $devices) {
            # WMI adds "_0" to the device name.
            if ($d.Enable -and ($ids -contains ($d.InstanceName -replace '_\d+$', ''))) {
                try { Set-CimInstance -InputObject $d -Property @{ Enable = $false } }
                catch { Add-Log "   nelze: $($d.InstanceName)" }
            }
        }
    }
}

Invoke-Step "Internet po kabelu bez uspávání" {
    Invoke-Change "vypnout Energy Efficient Ethernet" {
        Get-NetAdapter -Physical -ErrorAction SilentlyContinue |
            Get-NetAdapterAdvancedProperty -RegistryKeyword "*EEE" -ErrorAction SilentlyContinue |
            Where-Object { [string]$_.RegistryValue -ne "0" } |
            ForEach-Object { Set-NetAdapterAdvancedProperty -Name $_.Name -RegistryKeyword "*EEE" -RegistryValue 0 }
    }
}

Invoke-Step "Český čas, seřizuje se sám" {
    Invoke-Change "časové pásmo Praha" { Set-TimeZone -Id "Central Europe Standard Time" }
    Set-Reg "$HKLM\SYSTEM\CurrentControlSet\Services\W32Time\Parameters" "Type" "NTP" "String"
    Invoke-Change "služba Čas systému Windows: automaticky" {
        Set-Service -Name W32Time -StartupType Automatic
        Restart-Service -Name W32Time
    }
}

Invoke-Step "Žádná okna a reklamy přes pokladnu" {
    $win = "$HKLM\SOFTWARE\Policies\Microsoft\Windows"
    $cur = "$HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion"
    Set-Reg "$win\CloudContent" "DisableWindowsConsumerFeatures" 1
    Set-Reg "$win\OOBE" "DisablePrivacyExperience" 1
    Set-Reg "$win\EdgeUI" "AllowEdgeSwipe" 0
    Set-Reg "$win\Personalization" "NoLockScreen" 1
    Set-Reg "$HKLM\SOFTWARE\Policies\Microsoft\Dsh" "AllowNewsAndInterests" 0
    Set-Reg "$cur\Policies\System" "EnableFirstLogonAnimation" 0
    Set-Reg "$cur\Policies\System" "InactivityTimeoutSecs" 0
    Set-Reg "$cur\Policies\Explorer" "NoDriveTypeAutoRun" 255
}

Invoke-Step "Okno pokladny v Edge bez dotazů" {
    $edge = "$HKLM\SOFTWARE\Policies\Microsoft\Edge"
    # The register keeps parked and unfinished sales in the browser: never clear them.
    Set-Reg $edge "ClearBrowsingDataOnExit" 0
    Set-Reg $edge "HideFirstRunExperience" 1
    foreach ($off in @(
        "PasswordManagerEnabled", "TranslateEnabled", "SleepingTabsEnabled", "StartupBoostEnabled",
        "BackgroundModeEnabled", "HubsSidebarEnabled", "ShowRecommendationsEnabled",
        "DefaultBrowserSettingEnabled", "AutofillAddressEnabled", "AutofillCreditCardEnabled")) {
        Set-Reg $edge $off 0
    }
}

# Nobody in the shop will click "install updates", so they install by themselves,
# but never restart the PC while somebody is signed in during the day.
Invoke-Step "Aktualizace Windows nerestartují při prodeji" {
    $wu = "$HKLM\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate"
    Set-Reg $wu "SetActiveHours" 1
    Set-Reg $wu "ActiveHoursStart" 5
    Set-Reg $wu "ActiveHoursEnd" 23
    Set-Reg $wu "ExcludeWUDriversInQualityUpdate" 1
    Set-Reg $wu "DeferFeatureUpdates" 1
    Set-Reg $wu "DeferFeatureUpdatesPeriodInDays" 365
    Set-Reg "$wu\AU" "NoAutoUpdate" 0
    Set-Reg "$wu\AU" "AUOptions" 4
    Set-Reg "$wu\AU" "ScheduledInstallDay" 0
    Set-Reg "$wu\AU" "ScheduledInstallTime" 3
    Set-Reg "$wu\AU" "NoAutoRebootWithLoggedOnUsers" 1
}

# --- account ----------------------------------------------------------------

$script:autoLogin = $false
$script:autoLoginPw = $null
if ($Rezim -eq "Novy") {
    Invoke-Step "Účet $account s automatickým přihlášením" {
        $existing = $null
        if (-not $Zkouska) { $existing = Get-LocalUser -Name $account -ErrorAction SilentlyContinue }
        if ($existing -and $existing.Description -ne $accountMark) {
            throw "účet $account už existuje a nebyl vytvořen tímto skriptem; nechávám ho být"
        }
        # Windows 11 22H2+ ignores AutoAdminLogon with a blank password and
        # prompts to set up a password/PIN. Use a dedicated local password that
        # never expires and store it in Winlogon for unattended boot.
        $chars = "abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789"
        $bytes = New-Object byte[] 16
        $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
        $rng.GetBytes($bytes)
        $pw = -join ($bytes | ForEach-Object { $chars[$_ % $chars.Length] })
        $sec = ConvertTo-SecureString $pw -AsPlainText -Force
        if (-not $existing) {
            Invoke-Change "vytvořit účet $account" {
                New-LocalUser -Name $account -Password $sec -PasswordNeverExpires -AccountNeverExpires -Description $accountMark | Out-Null
            }
        } else {
            Invoke-Change "nastavit trvalé heslo pro automatické přihlášení účtu $account" {
                Set-LocalUser -Name $account -Password $sec -PasswordNeverExpires $true
            }
        }
        Invoke-Change "zakázat vynucenou změnu hesla u účtu $account" {
            & net.exe user $account /logonpasswordchg:no | Out-Null
        }
        # Group by SID: it is called "Users" only on English Windows.
        Invoke-Change "účet $account patří mezi běžné uživatele" {
            try { Add-LocalGroupMember -SID "S-1-5-32-545" -Member $account }
            catch { if ($_.FullyQualifiedErrorId -notlike "MemberExists*") { throw } }
        }
        $script:autoLoginPw = $pw
        $script:autoLogin = $true
    }
    if ($script:autoLogin) {
        Invoke-Step "Po zapnutí se počítač přihlásí sám" {
            $logon = "$HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon"
            Set-Reg $logon "DefaultUserName" $account "String"
            Set-Reg $logon "DefaultDomainName" ([Environment]::MachineName) "String"
            Invoke-Change "uložit heslo pro automatické přihlášení (neukládá se do výpisu na USB)" {
                New-ItemProperty -LiteralPath $logon -Name "DefaultPassword" -Value $script:autoLoginPw -PropertyType "String" -Force | Out-Null
            }
            Set-Reg $logon "AutoAdminLogon" "1" "String"
            Set-Reg $logon "ForceAutoLogon" "1" "String"
            Set-Reg "$HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\PasswordLess\Device" "DevicePasswordLessBuildVersion" 0
            # Disable Windows Hello / "Set up a PIN" prompt on sign-in.
            Set-Reg "$HKLM\SOFTWARE\Policies\Microsoft\PassportForWork" "Enabled" 0
            Invoke-Change "zrušit počítadlo automatických přihlášení" {
                Remove-ItemProperty -LiteralPath $logon -Name "AutoLogonCount" -ErrorAction SilentlyContinue
            }
        }
    }
}

function Set-UserSettings([string]$root) {
    $cv = "$root\Software\Microsoft\Windows\CurrentVersion"
    Set-Reg "$cv\PushNotifications" "ToastEnabled" 0
    Set-Reg "$cv\UserProfileEngagement" "ScoobeSystemSettingEnabled" 0
    foreach ($n in @("SoftLandingEnabled", "SystemPaneSuggestionsEnabled", "SubscribedContent-310093Enabled",
                     "SubscribedContent-338389Enabled", "SubscribedContent-338388Enabled")) {
        Set-Reg "$cv\ContentDeliveryManager" $n 0
    }
    # No question when somebody holds or taps Shift many times.
    Set-Reg "$root\Control Panel\Accessibility\StickyKeys" "Flags" "506" "String"
    Set-Reg "$root\Control Panel\Accessibility\Keyboard Response" "Flags" "122" "String"
    Set-Reg "$root\Control Panel\Accessibility\ToggleKeys" "Flags" "58" "String"
    Set-Reg "$root\Control Panel\Desktop" "ScreenSaveActive" "0" "String"
    Set-Reg "$root\Control Panel\Keyboard" "InitialKeyboardIndicators" "2" "String"
}

Invoke-Step "Klid na ploše: oznámení, spořič, Shift" {
    if ($Zkouska) { Set-UserSettings "Registry::HKEY_USERS\(uživatel)"; return }
    if ($Rezim -eq "Novy" -and -not $script:autoLogin) { throw "účet $account není připraven" }

    # The person at the PC, not the administrator who confirmed the script.
    $name = $account
    if ($Rezim -eq "Stavajici") {
        $name = (Get-CimInstance Win32_ComputerSystem).UserName
        if (-not $name) { throw "nikdo není přihlášen; spusťte skript přímo na počítači" }
        $sid = (New-Object Security.Principal.NTAccount($name)).Translate([Security.Principal.SecurityIdentifier]).Value
    } else {
        $sid = (Get-LocalUser -Name $name).SID.Value
    }
    Add-Log "   uživatel: $name"
    if (Test-Path -LiteralPath "Registry::HKEY_USERS\$sid") {
        Set-UserSettings "Registry::HKEY_USERS\$sid"
        return
    }
    # Not signed in now. Before the first sign-in there is no profile yet: change the
    # template that Windows copies for new accounts.
    $list = "$HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList"
    if (Test-Path -LiteralPath "$list\$sid") {
        $profileDir = (Get-ItemProperty -LiteralPath "$list\$sid").ProfileImagePath
    } else {
        $profileDir = (Get-ItemProperty -LiteralPath $list).Default
    }
    $hive = Join-Path ([Environment]::ExpandEnvironmentVariables($profileDir)) "NTUSER.DAT"
    Invoke-Native "reg.exe" @("load", "HKU\PokladnaSetup", $hive)
    try {
        Set-UserSettings "Registry::HKEY_USERS\PokladnaSetup"
    } finally {
        # PowerShell keeps registry handles open until they are collected.
        [GC]::Collect(); [GC]::WaitForPendingFinalizers()
        Start-Sleep -Milliseconds 500
        Invoke-Native "reg.exe" @("unload", "HKU\PokladnaSetup")
    }
}

# --- remote help --------------------------------------------------------------
# Tailscale = private network, RustDesk = the same screen the shop sees. Not Windows
# Remote Desktop: that one locks the screen in front of the shopkeeper.

function Install-Tool([string]$id, [string]$exe) {
    Add-Log "   winget: $id"
    if ($Zkouska -or (Test-Path -LiteralPath $exe)) { return }
    if (-not (Get-Command "winget.exe" -ErrorAction SilentlyContinue)) {
        throw "chybí winget; v Microsoft Store aktualizujte 'Instalační program aplikace' a spusťte skript znovu"
    }
    Write-Host "  Instaluji $id ..."
    # winget checks the file against its known hash.
    $ErrorActionPreference = "Continue"
    & winget.exe install --exact --id $id --source winget --silent --accept-source-agreements --accept-package-agreements | Out-Null
    if (-not (Test-Path -LiteralPath $exe)) { throw "instalace $id se nepovedla (kód $LASTEXITCODE), je počítač na internetu?" }
}

function Invoke-RustDesk([string[]]$arguments) {
    $ErrorActionPreference = "Continue"
    $out = (& $rustdesk @arguments 2>&1 | Out-String).Trim()
    if ($out -match "required|disabled") { throw "RustDesk: $out" }
    return $out
}

$tailscale = "$env:ProgramFiles\Tailscale\tailscale.exe"
$rustdesk  = "$env:ProgramFiles\RustDesk\rustdesk.exe"
# Addresses that only devices in your own Tailscale network can have.
$tailnet   = "100.64.0.0/10,fd7a:115c:a1e0::/48"
$script:remoteReady = $false

$remote = [bool]$Zkouska
if (-not $Zkouska) {
    Write-Host ""
    $remote = (Read-Host "Nastavit vzdálenou pomoc (Tailscale + RustDesk)? (A/N)").Trim() -match '^[aAyY]'
}
if ($remote) {
    Invoke-Step "Tailscale: soukromé spojení" {
        Install-Tool "Tailscale.Tailscale" $tailscale
        # --unattended: connected right after power-on, whoever is signed in.
        $options = @("--unattended=true", "--hostname=pokladna-$([Environment]::MachineName.ToLower())")
        Add-Log "   tailscale $($options -join ' ')"
        if (-not $Zkouska) {
            & { $ErrorActionPreference = "Continue"; & $tailscale status 2>&1 | Out-Null }
            if ($LASTEXITCODE -eq 0) {
                $arguments = @("set") + $options
            } else {
                Write-Host "  Přihlaste se SVÝM soukromým účtem Tailscale (odkaz se ukáže níže):" -ForegroundColor Yellow
                $arguments = @("up", "--timeout=10m") + $options
            }
            $p = Start-Process -FilePath $tailscale -ArgumentList $arguments -NoNewWindow -Wait -PassThru
            if ($p.ExitCode -ne 0) { throw "přihlášení se nedokončilo (kód $($p.ExitCode))" }
        }
        $script:remoteReady = $true
    }
    if ($script:remoteReady) {
        Invoke-Step "RustDesk: stejná obrazovka na dálku" {
            try {
                Install-Tool "RustDesk.RustDesk" $rustdesk
            } catch {
                throw "$($_.Exception.Message) — stáhněte rustdesk-*-x86_64.exe z https://github.com/rustdesk/rustdesk/releases/latest, otevřete ho, klikněte na Instalovat a spusťte NASTAVIT-WINDOWS znovu (volba 2)"
            }
            Invoke-Change "RustDesk: přístup jen z Tailscale ($tailnet), stálé heslo" {
                # The RustDesk service needs a moment after the installation. The limit
                # comes first and is read back: no password without it.
                $set = ""
                for ($i = 0; $i -lt 20 -and $set -ne $tailnet; $i++) {
                    if ($i -gt 0) { Start-Sleep -Seconds 3 }
                    try {
                        Invoke-RustDesk @("--option", "whitelist", $tailnet) | Out-Null
                        $set = Invoke-RustDesk @("--option", "whitelist")
                    } catch { $set = "" }
                }
                if ($set -ne $tailnet) { throw "nepodařilo se omezit přístup na Tailscale; heslo jsem nenastavil" }
                Invoke-RustDesk @("--option", "direct-server", "Y") | Out-Null
                Invoke-RustDesk @("--option", "verification-method", "use-permanent-password") | Out-Null

                $chars = "abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789"
                $bytes = New-Object byte[] 16
                $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
                $rng.GetBytes($bytes)
                $password = -join ($bytes | ForEach-Object { $chars[$_ % $chars.Length] })
                Invoke-RustDesk @("--password", $password) | Out-Null

                $ErrorActionPreference = "Continue"
                $ip = (& $tailscale ip -4 2>$null | Select-Object -First 1)
                Write-Host ""
                Write-Host "  VZDÁLENÁ POMOC - opište si do správce hesel, nikam se to neukládá:" -ForegroundColor Yellow
                Write-Host "    adresa: $ip"
                Write-Host "    heslo:  $password"
                Read-Host "  Opsáno? Stiskněte Enter" | Out-Null
                # One icon less to click by mistake in the shop.
                Remove-Item -LiteralPath "$env:PUBLIC\Desktop\RustDesk.lnk" -ErrorAction SilentlyContinue
            }
        }
        $script:todo.Add("Tailscale (login.tailscale.com, Machines): u tohoto počítače zvolte Disable key expiry, jinak se po 180 dnech odpojí.")
        $script:todo.Add("Vyzkoušejte RustDesk ze svého počítače ještě před odchodem, po restartu.")
    }
}

# --- only look, do not change -------------------------------------------------

if (-not $Zkouska) {
    try {
        $build = [Environment]::OSVersion.Version.Build
        if ($build -lt 22000) { $script:todo.Add("Tento počítač nemá Windows 11 (build $build).") }
        $disk = Get-PhysicalDisk | Where-Object { $_.MediaType -eq "HDD" }
        if ($disk) { $script:todo.Add("V počítači je pomalý disk (HDD). Pokud je na něm Windows, vyměňte ho za SSD.") }
        $bl = Get-BitLockerVolume -MountPoint $env:SystemDrive -ErrorAction SilentlyContinue
        if ($bl -and [string]$bl.VolumeStatus -ne "FullyDecrypted") {
            $script:todo.Add("Disk je šifrovaný (BitLocker). Uložte si obnovovací klíč, jinak se po změně BIOSu nemusíte dostat dovnitř.")
        }
    } catch { Add-Log "   kontrola: $($_.Exception.Message)" }
}
if (-not (Test-Path "C:\POS\pos.exe")) {
    $script:todo.Add("Pokladna ještě není nainstalovaná: zkopírujte ji do C:\POS a spusťte install.ps1.")
}
$script:todo.Add("BIOS (klávesa F1): After Power Loss = Last State. Heslo do BIOSu nedávejte.")

# --- summary ------------------------------------------------------------------

$header = @("Nastavení Windows pro pokladnu", "Počítač: $([Environment]::MachineName)",
            "Datum: $(Get-Date -Format 'yyyy-MM-dd HH:mm')", "Režim: $Rezim, zkouška: $Zkouska", "")
$fileName = "nastaveni-$([Environment]::MachineName)-$(Get-Date -Format 'yyyyMMdd-HHmmss').txt"
$saved = $null
foreach ($dir in @($PSScriptRoot, [Environment]::GetFolderPath("Desktop"))) {
    if ($saved -or -not $dir) { continue }
    try {
        $path = Join-Path $dir $fileName
        [IO.File]::WriteAllLines($path, [string[]]($header + $script:log), (New-Object System.Text.UTF8Encoding($true)))
        $saved = $path
    } catch { $saved = $null }
}

Write-Host ""
if ($script:problems.Count -eq 0) {
    Write-Host "HOTOVO." -ForegroundColor Green
} else {
    Write-Host "HOTOVO, ale $($script:problems.Count) kroků se nepovedlo (viz červené řádky)." -ForegroundColor Yellow
}
Write-Host ""
Write-Host "Zbývá ručně:"
foreach ($t in $script:todo) { Write-Host "  - $t" }
if ($saved) { Write-Host ""; Write-Host "Zápis změn: $saved" }
Write-Host ""

if (-not $Zkouska) {
    if ((Read-Host "Restartovat počítač teď? (A/N)").Trim() -match '^[aAyY]') { Restart-Computer -Force }
}
if ($script:problems.Count -gt 0) { exit 1 }
exit 0
