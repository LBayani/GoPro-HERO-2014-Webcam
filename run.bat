@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0app"
set "CARGO=cargo"
where cargo >nul 2>&1 || set "CARGO=%USERPROFILE%\.cargo\bin\cargo.exe"
"%CARGO%" build --release
if errorlevel 1 ( pause & exit /b 1 )
start "" "%~dp0app\target\release\gopro_webcam.exe"
