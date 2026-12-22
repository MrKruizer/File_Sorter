@echo off
setlocal
rem Local MSVC linker wrapper for Sorter.
rem VS 2022 Community on this machine has only onecore libs, so use VS 2019 BuildTools
rem (full x64 libs) + Windows SDK 10.0.22000.0. Update paths if the environment changes.
set "VS_ROOT=C:\Program Files (x86)\Microsoft Visual Studio\2019\BuildTools\VC\Tools\MSVC\14.29.30133"
set "SDK_ROOT=C:\Program Files (x86)\Windows Kits\10\Lib\10.0.22000.0"
if not exist "%VS_ROOT%\bin\HostX64\x64\link.exe" (
  echo msvc-link: VS 2019 BuildTools linker not found at "%VS_ROOT%" 1>&2
  exit /b 1
)
set "LIB=%VS_ROOT%\lib\x64;%SDK_ROOT%\um\x64;%SDK_ROOT%\ucrt\x64;%LIB%"
"%VS_ROOT%\bin\HostX64\x64\link.exe" %*
