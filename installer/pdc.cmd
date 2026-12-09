@echo off
setlocal
set "PDC_WAIT="
for %%I in (%*) do if /i "%%~I"=="--wait" set "PDC_WAIT=1"
if defined PDC_WAIT (
    start "ProjectDocs" /b /wait "%~dp0editor.exe" %*
) else (
    start "ProjectDocs" /b "%~dp0editor.exe" %*
)
exit /b %ERRORLEVEL%
