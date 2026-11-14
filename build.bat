@echo off
REM Local build helper for muser (Windows).
REM Usage: build.bat [debug|release]

setlocal
cd /d "%~dp0"

set MODE=%1
if "%MODE%"=="" set MODE=release

where cargo >nul 2>nul
if errorlevel 1 (
  echo [ERROR] cargo not found. Install Rust from https://rustup.rs
  pause
  exit /b 1
)

echo Building muser (%MODE%)...
if /I "%MODE%"=="debug" (
  cargo build
) else (
  cargo build --release
)
if errorlevel 1 (
  echo [ERROR] build failed.
  pause
  exit /b 1
)

if /I "%MODE%"=="release" (
  echo.
  echo Build complete: target\release\muser.exe
) else (
  echo.
  echo Build complete: target\debug\muser.exe
)

endlocal
