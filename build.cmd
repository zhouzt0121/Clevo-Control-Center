@echo off
setlocal
cd /d "%~dp0"
set "LIB=C:\Program Files (x86)\Windows Kits\10\Lib\10.0.26100.0\um\x64;C:\Program Files (x86)\Windows Kits\10\Lib\10.0.26100.0\ucrt\x64"
"D:\Rust\toolchain\bin\cargo.exe" build --release
if %errorlevel% neq 0 (
  echo Build failed!
  pause
  exit /b 1
)
copy /y target\release\clevo-cc-win.exe .\clevo-cc-win.exe >nul
echo Build succeeded: %~dp0clevo-cc-win.exe
pause
