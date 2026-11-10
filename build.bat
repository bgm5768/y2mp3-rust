@echo off
REM Local build helper for y2mp3-rust (Windows).
REM Usage: build.bat [debug|release]

setlocal
set MODE=%1
if "%MODE%"=="" set MODE=release

where cargo >nul 2>nul
if errorlevel 1 (
  echo [ERROR] cargo not found. Install Rust from https://rustup.rs
  exit /b 1
)

echo Building y2mp3-rust (%MODE%)...
cargo build --%MODE%
if errorlevel 1 (
  echo [ERROR] build failed.
  exit /b 1
)

if /I "%MODE%"=="release" (
  echo.
  echo Build complete: target\release\y2mp3-rust.exe
) else (
  echo.
  echo Build complete: target\debug\y2mp3-rust.exe
)

endlocal
