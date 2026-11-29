@echo off
setlocal EnableExtensions
cd /d "%~dp0"
title AI Desktop Companion (Pure Rust)
echo ========================================================
echo       Launching AI Desktop Companion (Pure Rust)
echo       Transparent Overlay ^| Native Kokoro TTS ^| Whisper STT
echo ========================================================

if exist "%~dp0local_ai_companion.exe" goto :run_local_exe
if exist "%~dp0target\release\local_ai_companion.exe" goto :run_release
if exist "%~dp0target\debug\local_ai_companion.exe" goto :run_debug
where cargo >nul 2>nul
if not errorlevel 1 (
    cargo run --release
    goto :after_run
)
echo [Error] Could not find local_ai_companion.exe or cargo on PATH.
exit /b 1

:run_local_exe
"%~dp0local_ai_companion.exe"
goto :after_run

:run_release
"%~dp0target\release\local_ai_companion.exe"
goto :after_run

:run_debug
"%~dp0target\debug\local_ai_companion.exe"
goto :after_run

:after_run
set "EXIT_CODE=%errorlevel%"
echo.
echo ========================================================
echo [System] Desktop Companion session ended (Exit code: %EXIT_CODE%).
echo [System] Press any key to close this terminal...
echo ========================================================
pause >nul
