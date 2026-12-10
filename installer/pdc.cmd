@echo off
rem ProjectDocs command-line entry: pdc [options] [file or directory]
rem
rem Why the normal path throws the output away (fixed 2026-12-10)
rem ---------------------------------------------------------------
rem To be able to print to a terminal, the GUI editor calls
rem AttachConsole(ATTACH_PARENT_PROCESS) on the terminal that started it.
rem From that moment the editor IS a member of that console, and the Windows
rem default handling for a console member is to terminate it outright when:
rem   * the terminal window / tab is closed  (CTRL_CLOSE_EVENT)
rem   * the user presses Ctrl+C in it        (CTRL_C_EVENT)
rem Both are silent: no unsaved-changes prompt, no crash report, no exit backup.
rem Measured with the installed 0.1.3 build:
rem   start /b "" editor.exe            -> closing that terminal: process gone,
rem                                        window.txt / ime.log untouched
rem   start /b "" editor.exe > out.txt  -> closing that terminal: still alive
rem                                        (it never attached)
rem So the normal path (no --wait, no --option at all) redirects both streams to
rem NUL: the editor then decides "the caller does not want a console", never
rem attaches, and closing the terminal cannot touch it.  Runs that must wait for
rem the window (--wait) or that must show output (any --option) keep the console.
rem
rem This protection relies on console.rs classifying ">nul" as "no console"
rem (NUL is a character device, so it used to look exactly like a console).
setlocal
set "PDC_WAIT="
set "PDC_FLAGS="
for %%I in (%*) do call :pdc_scan "%%~I"
if defined PDC_WAIT goto :pdc_wait
if defined PDC_FLAGS goto :pdc_plain
start "ProjectDocs" /b "%~dp0editor.exe" %* >nul 2>nul
exit /b %ERRORLEVEL%

:pdc_plain
start "ProjectDocs" /b "%~dp0editor.exe" %*
exit /b %ERRORLEVEL%

:pdc_wait
start "ProjectDocs" /b /wait "%~dp0editor.exe" %*
exit /b %ERRORLEVEL%

:pdc_scan
set "PDC_A=%~1"
if /i "%PDC_A%"=="--wait" set "PDC_WAIT=1"
if "%PDC_A:~0,1%"=="-" set "PDC_FLAGS=1"
exit /b 0
