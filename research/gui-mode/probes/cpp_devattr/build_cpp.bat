# build_cpp.bat — 用 MSVC 编译 cpp_devattr.cpp
#
# 依赖：Visual Studio 2022/2026 自带的 cl.exe 与 Windows SDK。
# 用法：在已调用 vcvars64 的 cmd 里跑，或直接用 build_cpp.ps1 包装。
#
# 编译选项说明：
#   /O2   优化
#   /MT   静态链接 CRT（避免目标机器缺 VCRUNTIME140.dll）
#   /GL   全程序优化
#   /DNDEBUG  关断言

@echo off
setlocal

cl /nologo /O2 /MT /GL /DNDEBUG /W3 /EHsc cpp_devattr.cpp ^
   /Fe:cpp_devattr.exe ^
   /link /LTCG d3d11.lib dxgi.lib user32.lib kernel32.lib ole32.lib

if errorlevel 1 (
    echo.
    echo [失败] 编译未通过
    exit /b 1
)

echo.
echo [成功] 产物：cpp_devattr.exe
