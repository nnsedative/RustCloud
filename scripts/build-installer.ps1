param(
    [string]$UpdateRepo = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

Get-Process rustcloud -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 300

$cargoToml = Get-Content "$root\Cargo.toml" -Raw
$verMatch = [regex]::Match($cargoToml, '(?m)^version\s*=\s*"([^"]+)"')
if (-not $verMatch.Success) {
    throw "Could not parse version from Cargo.toml"
}
$version = $verMatch.Groups[1].Value

if ($UpdateRepo.Trim()) {
    $env:RUSTCLOUD_UPDATE_REPO = $UpdateRepo.Trim()
}

$winlibs = (Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\BrechtSanders.WinLibs.POSIX.MSVCRT*\*\bin" -Directory -ErrorAction SilentlyContinue | Select-Object -First 1).FullName
if ($winlibs) {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$winlibs;$env:PATH"
} else {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
}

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

& $iscc "/DMyAppVersion=$version" "$root\installer\RustCloud.iss"
if ($LASTEXITCODE -ne 0) { throw "ISCC failed" }

$setupFile = Get-Item "$root\dist\RustCloud-$version-Setup.exe"
$hash = (Get-FileHash $setupFile.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
Set-Content -Path "$($setupFile.FullName).sha256" -Value "$hash  $($setupFile.Name)" -NoNewline
$setupFile | Select-Object FullName, Length, LastWriteTime
