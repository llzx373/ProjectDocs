@echo off
rem ===================================================================
rem  一键取「输入法日志」：双击本文件，照提示敲几个键，关窗后日志自动打开。
rem  为什么要有它：旧版本只在设了 PDC_IME_LOG 时才写日志，少一步就是空文件。
rem  这里把日志路径固定成脚本旁边的 ime-diag.log —— 不依赖环境变量，
rem  也不依赖 %LOCALAPPDATA% 能不能写。
rem ===================================================================
chcp 65001 >nul
cd /d "%~dp0"
set "PDC_IME_LOG=%~dp0ime-diag.log"
set "PDC_IME="
set "PDC_TSF_VARIANT="
if exist "ime-diag.log" del "ime-diag.log"
if not exist "sample.txt" echo Diagnostics sample file. > "sample.txt"
echo.
echo   ============ 取输入法日志 ============
echo   1) 在刚弹出的编辑器窗口里，切到「豆包输入法」
echo   2) 敲：n i h a o 然后空格
echo   3) 关掉那个窗口（提示未保存时选「放弃修改」）
echo   =====================================
echo.
start /wait "" "%~dp0editor.exe" "%~dp0sample.txt"
echo.
if exist "ime-diag.log" goto ok
echo   [失败] 没有生成日志文件，请把这一屏截图发回去。
pause
exit /b 1
:ok
echo   日志已生成：%~dp0ime-diag.log
start "" notepad "%~dp0ime-diag.log"
exit /b 0
