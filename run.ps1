$ErrorActionPreference = "Stop"
$msysBin = "C:\msys64\mingw64\bin"
if (Test-Path (Join-Path $msysBin "x86_64-w64-mingw32-gcc.exe")) {
    $env:PATH = "$msysBin;$env:PATH"
} else {
    $gccExe = Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\BrechtSanders.WinLibs*" -Recurse -Filter "x86_64-w64-mingw32-gcc.exe" -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($gccExe) {
        $env:PATH = "$($gccExe.DirectoryName);$env:PATH"
    }
}
$env:CMAKE_GENERATOR = "Ninja"

$rootExe = Join-Path $PSScriptRoot "Cinder.exe"
$targetExe = Join-Path $PSScriptRoot "target\release\cinder.exe"

if (Test-Path $rootExe) {
    & $rootExe
} else {
    if (-not (Test-Path $targetExe)) {
        Write-Host "Building Cinder release binary..."
        cargo +stable-x86_64-pc-windows-gnu build --release
    }
    & $targetExe
}
