param([Parameter(Mandatory)][ValidateSet('Install','Remove','Prepare','SelfTest')] [string]$Mode,
      [string]$Directory)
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

if ($Mode -eq 'SelfTest') {
    $old = '%USERPROFILE%\bin;C:\App Old;'
    $new = Update-PwUserPath $old 'C:\App' $false
    if ($new -ne "$old;C:\App" -or (Update-PwUserPath $new 'c:\app' $false) -ne $new -or
        (Update-PwUserPath $new 'C:\App' $true) -ne $old) { throw 'PATH round trip failed' }
    return
}

if (!$Directory -or $Directory.Contains(';')) { throw 'Invalid PATH directory' }
$pw = Join-Path $Directory 'pw.exe'
if ($Mode -ne 'Install') {
    # Release only background processes from this installation before replacing files.
    Get-CimInstance Win32_Process -Filter "Name='pw.exe'" | Where-Object {
        $_.ExecutablePath -eq $pw -and $_.CommandLine -match '^(?:"[^"]+"|\S+)\s+(?:agent(?:\s|$)|native-host(?:\s|$)|chrome-extension://)'
    } | ForEach-Object {
        Stop-Process -Id $_.ProcessId -ErrorAction SilentlyContinue
    }
    if ($Mode -eq 'Prepare') { return }
}

$removing = $Mode -eq 'Remove'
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
