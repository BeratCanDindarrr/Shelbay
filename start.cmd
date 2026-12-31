@echo off
cd /d "%~dp0"
if not exist "Shelbay.exe" call build.cmd
if not exist "newterminal-pty.exe" call build.cmd
if not exist "newterminal-worker.exe" call build.cmd
if not exist ".local\check\Check.dll" call build.cmd
if exist "Shelbay.exe" start "" "%~dp0Shelbay.exe"
