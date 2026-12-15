<#
.SYNOPSIS
  在当前用户 (HKCU) 下为 Chrome 与 Microsoft Edge 注册 1e9-PassWord 原生消息主机 (uno.1e9.pw)。
.DESCRIPTION
  生成启动桥接批处理与原生消息清单 JSON，并写入：
    - HKCU:\Software\Google\Chrome\NativeMessagingHosts\uno.1e9.pw
    - HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\uno.1e9.pw
  不需要管理员权限，不修改 HKLM 全局注册表。
.PARAMETER PwExePath
  pw.exe 的完整路径。默认依次查找同目录或 PATH 中的 pw.exe。
#>
param(
  [string]$PwExePath = ""
)

$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($PwExePath)) {
  $cmd = Get-Command pw.exe -ErrorAction SilentlyContinue
  if ($null -eq $cmd) {
    throw "未在 PATH 中找到 pw.exe，请通过 -PwExePath C:\path\to\pw.exe 指定。"
  }
  $PwExePath = $cmd.Source
}

$ResolvedPw = (Resolve-Path $PwExePath).Path
$HostDir = Join-Path $env:APPDATA "1e9pw\native-host"
New-Item -ItemType Directory -Force -Path $HostDir | Out-Null

# Chrome Windows 原生消息清单 path 指向单文件脚本，内部调用 pw.exe native-host
$LauncherPath = Join-Path $HostDir "pw-native-host.cmd"
$LauncherContent = "@echo off`r`n`"$ResolvedPw`" native-host %*`r`n"
Set-Content -Path $LauncherPath -Value $LauncherContent -Encoding Ascii

$TemplatePath = Join-Path $PSScriptRoot "uno.1e9.pw.json.template"
$EscapedLauncher = $LauncherPath.Replace("\", "\\")
$ManifestJson = (Get-Content -Raw -Path $TemplatePath).Replace("__PW_NATIVE_HOST_PATH__", $EscapedLauncher)

$ManifestPath = Join-Path $HostDir "uno.1e9.pw.json"
Set-Content -Path $ManifestPath -Value $ManifestJson -Encoding UTF8

$RegTargets = @(
  "HKCU:\Software\Google\Chrome\NativeMessagingHosts\uno.1e9.pw",
  "HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\uno.1e9.pw"
)

foreach ($RegKey in $RegTargets) {
  New-Item -Path $RegKey -Force | Out-Null
  Set-ItemProperty -Path $RegKey -Name "(Default)" -Value $ManifestPath
  Write-Host "已注册: $RegKey -> $ManifestPath"
}
