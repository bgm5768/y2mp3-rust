@echo off
REM Downloads yt-dlp and ffmpeg into resources\bin so the app can use them
REM without any manual setup.

setlocal
set TARGET=%~dp0..\resources\bin

if not exist "%TARGET%" mkdir "%TARGET%"

echo [1/2] Downloading yt-dlp...
powershell -NoProfile -ExecutionPolicy Bypass -Command ^
  "$ProgressPreference='SilentlyContinue';" ^
  "Invoke-WebRequest -Uri 'https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe' -OutFile '%TARGET%\yt-dlp.exe' -UseBasicParsing"

if errorlevel 1 (
  echo [ERROR] yt-dlp download failed.
  exit /b 1
)

echo [2/2] Downloading ffmpeg...
powershell -NoProfile -ExecutionPolicy Bypass -Command ^
  "$ProgressPreference='SilentlyContinue';" ^
  "$zip='%TEMP%\ffmpeg.zip';" ^
  "Invoke-WebRequest -Uri 'https://github.com/GyanD/codexffmpeg/releases/latest/download/ffmpeg-release-essentials.zip' -OutFile $zip -UseBasicParsing;" ^
  "Expand-Archive -Path $zip -DestinationPath '%TEMP%\ffmpeg-extract' -Force;" ^
  "$exe = Get-ChildItem -Path '%TEMP%\ffmpeg-extract' -Recurse -Filter 'ffmpeg.exe' | Select-Object -First 1;" ^
  "if ($exe) { Copy-Item $exe.FullName '%TARGET%\ffmpeg.exe' -Force; Write-Host 'ffmpeg installed' } else { throw 'ffmpeg.exe not found in archive' }"

if errorlevel 1 (
  echo [ERROR] ffmpeg download failed.
  exit /b 1
)

echo.
echo Done. Binaries are in %TARGET%
endlocal
