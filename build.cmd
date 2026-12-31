@echo off
setlocal
cd /d "%~dp0"
if exist ".local\cargo\registry" set "CARGO_HOME=%CD%\.local\cargo"
if exist ".local\sdk\bin\rustc.exe" set "RUSTC=%CD%\.local\sdk\bin\rustc.exe"
set "RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-msvc"
set "DOTNET_CLI_HOME=%CD%\.local\dotnet"
set "DOTNET_CLI_TELEMETRY_OPTOUT=1"
cargo build --manifest-path native\Cargo.toml --locked || exit /b 1
dotnet build roslyn\Check.csproj -o .local\check -p:NuGetAudit=false || exit /b 1
if "%~1"=="--package" exit /b 0
fc.exe /b "native\target\debug\newterminal-core.exe" "newterminal-pty.exe" >nul 2>nul || copy /y "native\target\debug\newterminal-core.exe" "newterminal-pty.exe" >nul || exit /b 1
fc.exe /b "native\target\debug\newterminal-worker.exe" "newterminal-worker.exe" >nul 2>nul || copy /y "native\target\debug\newterminal-worker.exe" "newterminal-worker.exe" >nul || exit /b 1
fc.exe /b "native\target\debug\newterminal-native.exe" "Shelbay.exe" >nul 2>nul || copy /y "native\target\debug\newterminal-native.exe" "Shelbay.exe" >nul || exit /b 1

