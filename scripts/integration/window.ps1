#requires -Version 7.4
param([int]$ProcessId, [string]$File, [switch]$Cleanup)
$ErrorActionPreference = 'Stop'
if ($Cleanup) {
    $dir = $env:WEBVIEW2_USER_DATA_FOLDER
    if (!$dir -or $dir -notlike '*\pw-it-*\A\webview') { throw 'Unexpected WebView2 directory' }
    Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" |
        Where-Object { $_.ParentProcessId -eq $ProcessId -and $_.CommandLine -and
            $_.CommandLine.Contains($dir) } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -ErrorAction SilentlyContinue }
    return
}
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class Capture {
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hwnd, IntPtr hdc, uint flags);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    public struct Rect { public int Left, Top, Right, Bottom; }
}
'@
[Capture]::SetProcessDPIAware() | Out-Null
$process = Get-Process -Id $ProcessId
if ($process.Name -ne '1e9-password-desktop') { throw 'Unexpected window owner' }
$handle = $process.MainWindowHandle
$rect = [Capture+Rect]::new()
if (![Capture]::GetClientRect($handle, [ref]$rect)) { throw 'Window unavailable' }
$bitmap = [Drawing.Bitmap]::new($rect.Right, $rect.Bottom)
$graphics = [Drawing.Graphics]::FromImage($bitmap)
[Capture]::SetForegroundWindow($handle) | Out-Null
Start-Sleep -Milliseconds 700
try {
    if ([Capture]::GetForegroundWindow() -ne $handle) { exit 2 }
    # PW_CLIENTONLY | PW_RENDERFULLCONTENT，只取本窗口，避免桌面通知入镜。
    $dc = $graphics.GetHdc()
    try {
        if (![Capture]::PrintWindow($handle, $dc, 3)) { throw 'Capture failed' }
    } finally {
        $graphics.ReleaseHdc($dc)
    }
} finally {
    $graphics.Dispose()
}
$bitmap.Save($File, [Drawing.Imaging.ImageFormat]::Png)
$bitmap.Dispose()
