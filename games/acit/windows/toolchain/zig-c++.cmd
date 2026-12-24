@echo off
rem The C++ compiler as one program, for tools that take a single path (the cc crate).
if not defined ZIG_EXE set "ZIG_EXE=%~dp0..\..\tools\venv\Lib\site-packages\ziglang\zig.exe"
"%ZIG_EXE%" c++ -target x86_64-windows-gnu %*
