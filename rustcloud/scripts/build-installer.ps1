$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

Get-Process rustcloud -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 300

$winlibs = (Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\BrechtSanders.WinLibs.POSIX.MSVCRT*\*\bin" -Directory | Select-Object -First 1).FullName
if (-not $winlibs) {
    throw "WinLibs MinGW bin directory not found"
}
$env:PATH = "$env:USERPROFILE\.cargo\bin;$winlibs;$env:PATH"

cargo test
if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }

cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }

$iscc = @(
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1

if (-not $iscc) {
    $cmd = Get-Command iscc -ErrorAction SilentlyContinue
    if ($cmd) { $iscc = $cmd.Source }
}
if (-not $iscc) {
    throw "Inno Setup ISCC.exe not found"
}

& $iscc "$root\installer\RustCloud.iss"
if ($LASTEXITCODE -ne 0) { throw "ISCC failed" }

Get-Item "$root\dist\RustCloud-*-Setup.exe" | Select-Object FullName, Length, LastWriteTime
