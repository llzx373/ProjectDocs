@echo off
setlocal
if /i "%~1"=="/Q" goto quiet
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" %*
goto done
:quiet
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" -Quiet
:done
if errorlevel 1 (
    echo Installation failed. Close ProjectDocs and try again.
    if not "%~1"=="/Q" pause
    exit /b 1
)
exit /b 0
