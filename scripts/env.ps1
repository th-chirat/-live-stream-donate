# Dot-source in each new PowerShell window:  . .\scripts\env.ps1
# Points Rust, cargo, npm and temp files at .tools\ in this project, so nothing builds on drive C:.
$tools = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot "..\.tools"))
$env:RUSTUP_HOME = "$tools\rustup"
$env:CARGO_HOME = "$tools\cargo"
$env:CARGO_TARGET_DIR = "$tools\target"
$env:RUSTUP_TOOLCHAIN = "stable-x86_64-pc-windows-gnullvm"
$env:TEMP = "$tools\tmp"
$env:TMP = "$tools\tmp"
$env:npm_config_cache = "$tools\npm-cache"
$env:PATH = "$tools\cargo\bin;$tools\llvm-mingw\bin;$env:PATH"
New-Item -ItemType Directory -Force "$tools\tmp" | Out-Null
