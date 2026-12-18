@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0app"
set "CARGO=cargo"
where cargo >nul 2>&1 || set "CARGO=%USERPROFILE%\.cargo\bin\cargo.exe"
"%CARGO%" build --release
pause
