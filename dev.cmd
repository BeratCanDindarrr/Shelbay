@echo off
setlocal
cd /d "%~dp0" || goto failed
if exist "%USERPROFILE%\.cargo\bin\cargo.exe" set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
if exist ".local\cargo\registry" set "CARGO_HOME=%CD%\.local\cargo"
if exist ".local\sdk\bin\rustc.exe" set "RUSTC=%CD%\.local\sdk\bin\rustc.exe"
set "RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-msvc"
set "DOTNET_CLI_HOME=%CD%\.local\dotnet"
set "DOTNET_CLI_TELEMETRY_OPTOUT=1"
call build.cmd || goto failed
start "" "%~dp0Shelbay.exe" --dev || goto failed
exit /b 0
:failed
echo Shelbay baslatilamadi. Yukaridaki hata mesajini kontrol edin.
pause
exit /b 1
