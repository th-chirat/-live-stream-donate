# One-time setup of the Windows build toolchain inside .tools\ (about 3 GB, no admin needed,
# nothing installed system-wide). Uses Rust's gnullvm host + llvm-mingw, so Visual Studio is not required.
$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "env.ps1")
$tools = Split-Path $env:CARGO_HOME

if (-not (Test-Path "$tools\cargo\bin\rustup.exe")) {
    Write-Host "Installing Rust (gnullvm) ..."
    Invoke-WebRequest "https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe" -OutFile "$env:TEMP\rustup-init.exe"
    & "$env:TEMP\rustup-init.exe" -y --default-host x86_64-pc-windows-gnullvm --default-toolchain stable `
        --profile minimal --target wasm32-unknown-unknown --no-modify-path
    Remove-Item "$env:TEMP\rustup-init.exe"
}

if (-not (Test-Path "$tools\llvm-mingw\bin\dlltool.exe")) {
    Write-Host "Downloading llvm-mingw ..."
    $rel = Invoke-RestMethod "https://api.github.com/repos/mstorsjo/llvm-mingw/releases/latest" -Headers @{ "User-Agent" = "setup" }
    $asset = $rel.assets | Where-Object name -match 'ucrt-x86_64\.zip$' | Select-Object -First 1
    Invoke-WebRequest $asset.browser_download_url -OutFile "$env:TEMP\llvm-mingw.zip"
    Push-Location $env:TEMP
    tar -xf llvm-mingw.zip   # Expand-Archive fails on this zip
    Pop-Location
    $dir = Get-ChildItem $env:TEMP -Directory | Where-Object Name -like 'llvm-mingw-*' | Select-Object -First 1
    Move-Item $dir.FullName "$tools\llvm-mingw"
    Remove-Item "$env:TEMP\llvm-mingw.zip"
}

Write-Host "Installing worker-build ..."
cargo install -q "worker-build@~0.8"
rustc --version
worker-build --version
Write-Host "Done. In new windows run:  . .\scripts\env.ps1"
