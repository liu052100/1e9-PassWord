param([Parameter(Mandatory)][ValidateSet('Install','Remove','Prepare','SelfTest')] [string]$Mode,
      [string]$Directory,
      [string]$Version)
$ErrorActionPreference = 'Stop'

function Update-PwUserPath([string]$PathValue, [string]$Directory, [bool]$Remove) {
    $entries = $PathValue -split ';'
    if ($Remove) {
        return (($entries | Where-Object { $_ -ne $Directory }) -join ';')
    }
    if ($entries -contains $Directory) { return $PathValue }
    if (!$PathValue) { return $Directory }
    return "$PathValue;$Directory"
}

function Start-PwAgent([string]$Executable) {
    try {
        & $Executable agent --detach
        if ($LASTEXITCODE) { throw "exit code $LASTEXITCODE" }
    } catch {
        Write-Warning 'Could not start pw agent. Run pw agent --detach to retry.'
    }
}

# Background processes the installer may stop: the agent and browser native hosts.
# `pw mcp` and interactive commands are left running on the moved-aside copy.
function Test-PwBackgroundCommand([string]$CommandLine) {
    return $CommandLine -match '^(?:"[^"]+"|\S+)\s+(?:agent(?:\s|$)|native-host(?:\s|$)|chrome-extension://)'
}

function Test-PwFileFree([string]$Path) {
    if (!(Test-Path -LiteralPath $Path)) { return $true }
    try {
        [System.IO.File]::Open($Path, 'Open', 'ReadWrite', 'None').Dispose()
        return $true
    } catch {
        return $false
    }
}

function Stop-PwBackground([string]$Executable, [int]$TimeoutSeconds = 10) {
    $targets = @(Get-CimInstance Win32_Process -Filter "Name='pw.exe'" | Where-Object {
        $_.ExecutablePath -eq $Executable -and (Test-PwBackgroundCommand $_.CommandLine)
    })
    foreach ($p in $targets) { Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue }
    $ids = @($targets | ForEach-Object { $_.ProcessId })
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    do {
        $alive = @($ids | Where-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue })
        if (!$alive.Count) { return }
        Start-Sleep -Milliseconds 200
    } while ((Get-Date) -lt $deadline)
    throw "Could not stop the running pw agent (PID $($alive -join ', ')). End it in Task Manager, then run the installer again."
}

# Move pw.exe aside BEFORE stopping anything. `pw mcp`, native hosts and the CLI restart a missing agent
# from pw.exe within a second, which would lock the file again before it is replaced. A running exe can be
# renamed (it keeps reporting its original path), so once moved any restart fails until the new pw.exe is
# written, and from then on it starts the new version. Leftover copies are deleted by a later run once free.
function Invoke-PwPrepare([string]$Directory) {
    $pw = Join-Path $Directory 'pw.exe'
    Clear-PwOldBinaries $Directory
    $aside = $null
    if (Test-Path -LiteralPath $pw) {
        $aside = "$pw.old-$(Get-Date -Format yyyyMMddHHmmssfff)"
        try {
            [System.IO.File]::Move($pw, $aside)
        } catch {
            throw "pw.exe cannot be replaced ($($_.Exception.Message)). Close programs using pw (AI tools with the pw MCP server, terminals running pw), then run the installer again."
        }
    }
    try {
        Stop-PwBackground $pw
    } catch {
        if ($aside -and !(Test-Path -LiteralPath $pw)) { [System.IO.File]::Move($aside, $pw) }
        throw
    }
}

function Clear-PwOldBinaries([string]$Directory) {
    Get-ChildItem -LiteralPath $Directory -Filter 'pw.exe.old-*' -File -ErrorAction SilentlyContinue | ForEach-Object {
        try { Remove-Item -LiteralPath $_.FullName -Force } catch { }
    }
}

function Test-PwVersion([string]$Executable, [string]$Expected) {
    $reported = (& $Executable --version 2>$null | Out-String).Trim()
    return @{ Ok = ($reported -match "(?:^|\s)v?$([regex]::Escape($Expected))$"); Reported = $reported }
}

if ($Mode -eq 'SelfTest') {
    $old = '%USERPROFILE%\bin;C:\App Old;'
    $new = Update-PwUserPath $old 'C:\App' $false
    if ($new -ne "$old;C:\App" -or (Update-PwUserPath $new 'c:\app' $false) -ne $new -or
        (Update-PwUserPath $new 'C:\App' $true) -ne $old) { throw 'PATH round trip failed' }
    if (!(Test-PwBackgroundCommand '"C:\A B\pw.exe" agent --detach') -or !(Test-PwBackgroundCommand 'pw.exe native-host') -or
        (Test-PwBackgroundCommand '"C:\A B\pw.exe" mcp') -or (Test-PwBackgroundCommand 'pw.exe agentx')) { throw 'Background command match failed' }
    $temp = Join-Path $env:TEMP "pw test $([guid]::NewGuid())"
    New-Item -ItemType Directory -Path $temp | Out-Null
    $started = @()
    try {
        $fake = Join-Path $temp 'pw.exe'
        @'
class Fake {
    static void Main(string[] args) {
        if (args.Length == 1 && args[0] == "--version") { System.Console.WriteLine("pw 9.9.9"); return; }
        if (args.Length > 1 && args[1] == "hold") { System.Threading.Thread.Sleep(60000); return; }
        System.IO.File.WriteAllText(System.AppDomain.CurrentDomain.BaseDirectory + "args", string.Join(" ", args));
    }
}
'@ | Set-Content -LiteralPath "$temp\fake.cs"
        & "$env:windir/Microsoft.NET/Framework64/v4.0.30319/csc.exe" /nologo "/out:$fake" "$temp\fake.cs"
        if ($LASTEXITCODE) { throw 'Failed to compile fake pw.exe' }
        Start-PwAgent $fake
        if ((Get-Content -Raw -LiteralPath "$temp\args") -ne 'agent --detach') { throw 'Agent start failed' }

        if (!(Test-PwVersion $fake '9.9.9').Ok -or (Test-PwVersion $fake '9.9.99').Ok -or (Test-PwVersion $fake '9.9').Ok) {
            throw 'Version check failed'
        }

        # Prepare moves pw.exe aside first, stops the agent and leaves other pw commands (like pw mcp) running.
        $agent = Start-Process -FilePath $fake -ArgumentList 'agent', 'hold' -WindowStyle Hidden -PassThru
        $other = Start-Process -FilePath $fake -ArgumentList 'mcp', 'hold' -WindowStyle Hidden -PassThru
        $started += $agent, $other
        if (Test-PwFileFree $fake) { throw 'Running pw.exe should be locked' }
        Invoke-PwPrepare $temp
        if (!$agent.HasExited -and !$agent.WaitForExit(2000)) { throw 'Agent was not stopped' }
        if ($other.HasExited) { throw 'Non-agent pw process should keep running' }
        $aside = @(Get-ChildItem -LiteralPath $temp -Filter 'pw.exe.old-*')
        if ((Test-Path -LiteralPath $fake) -or $aside.Count -ne 1) { throw 'pw.exe was not moved aside' }
        # The new pw.exe can be written even though an old copy is still running.
        Copy-Item -LiteralPath $aside[0].FullName -Destination $fake
        if (!(Test-PwFileFree $fake)) { throw 'New pw.exe should be writable' }
        Clear-PwOldBinaries $temp
        if (!(Test-Path -LiteralPath $aside[0].FullName)) { throw 'In-use old binary should be kept' }
        Stop-Process -Id $other.Id -Force
        $other.WaitForExit(5000) | Out-Null
        Clear-PwOldBinaries $temp
        if (@(Get-ChildItem -LiteralPath $temp -Filter 'pw.exe.old-*').Count) { throw 'Old binary was not cleaned up' }

        # If pw.exe cannot be moved, Prepare fails before anything changes.
        $handle = [System.IO.File]::Open($fake, 'Open', 'Read', 'None')
        try {
            $failed = $false
            try { Invoke-PwPrepare $temp } catch { $failed = $true }
            if (!$failed -or !(Test-Path -LiteralPath $fake)) { throw 'Prepare should fail and keep pw.exe' }
        } finally {
            $handle.Dispose()
        }
        Invoke-PwPrepare (Join-Path $temp 'missing')  # nothing installed yet is fine
    } finally {
        foreach ($p in $started) { if (!$p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue; $p.WaitForExit(5000) | Out-Null } }
        Remove-Item -LiteralPath $temp -Recurse -Force
    }
    return
}

if (!$Directory -or $Directory.Contains(';')) { throw 'Invalid PATH directory' }
$pw = Join-Path $Directory 'pw.exe'
if ($Mode -ne 'Install') {
    if ($Mode -eq 'Prepare') {
        # Fail before any file is written rather than leave a half-updated install.
        Invoke-PwPrepare $Directory
        return
    }
    # Release only background processes from this installation before removing files.
    Stop-PwBackground $pw
    Clear-PwOldBinaries $Directory
}

$removing = $Mode -eq 'Remove'
if (!$removing) {
    Clear-PwOldBinaries $Directory
    if ($Version) {
        $check = Test-PwVersion $pw $Version
        if (!$check.Ok) { throw "pw.exe reports '$($check.Reported)', expected $Version. Close all pw programs and run the installer again." }
    }
}
$action = if ($removing) { 'uninstall-autostart' } else { 'install-autostart' }
if (!$removing -or (Test-Path -LiteralPath $pw)) {
    & $pw agent $action
    if ($LASTEXITCODE) { throw "pw agent $action failed" }
}

$manifest = Join-Path $Directory 'uno.1e9.pw.json'
foreach ($browser in 'Google\Chrome','Microsoft\Edge') {
    $key = "HKCU:\Software\$browser\NativeMessagingHosts\uno.1e9.pw"
    if (!$removing) {
        New-Item -Path $key -Force | Out-Null
        Set-Item -LiteralPath $key -Value $manifest
    } elseif ((Test-Path -LiteralPath $key) -and (Get-Item -LiteralPath $key).GetValue('') -eq $manifest) {
        Remove-Item -LiteralPath $key
    }
}

# Keep raw %variables%, registry type and PATH entries already owned by the user.
$envKey = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
$original = $envKey.GetValue('Path', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
$marker = 'HKCU:\Software\1e9pw-installer'
if ($removing -and (!(Test-Path $marker) -or (Get-Item $marker).GetValue('AddedPath') -ne $Directory)) { return }
$updated = Update-PwUserPath $original $Directory $removing
if ($original -ne $updated) {
    $kind = if ($null -eq $original) { [Microsoft.Win32.RegistryValueKind]::ExpandString } else { $envKey.GetValueKind('Path') }
    if ($updated) { $envKey.SetValue('Path', $updated, $kind) }
    else { $envKey.DeleteValue('Path', $false) }
    if (!$removing) {
        New-Item -Path $marker -Force | Out-Null
        Set-ItemProperty $marker -Name AddedPath -Value $Directory
    }
}
if ($removing) { Remove-Item -LiteralPath $marker }
else { Start-PwAgent $pw }
