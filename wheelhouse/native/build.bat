@echo off
rem Build the app, or part of it, with Buck2, into build\:
rem
rem   native\build wheelhouse [release]   wheelhouse.exe with the DLLs it loads beside it, and the
rem                                       native Git watcher
rem   native\build watcher [release]      wheelhouse-git-watcher.exe alone
rem   native\build meta                   the generated sources under native\src, rewritten
rem
rem Without arguments it builds the app. WHEELHOUSE_CFLAGS adds C compiler flags. Buck2 comes from
rem buck2\fetch-tools.sh, so Git's bash must be on PATH.
setlocal enabledelayedexpansion
cd /D "%~dp0..\.."
set "root=%CD%"
set "wheelhouse=" & set "watcher=" & set "meta=" & set "suffix=" & set "config="
if "%~1"=="" set "wheelhouse=1"
for %%a in (%*) do (
  set "known="
  for %%k in (wheelhouse watcher meta release) do if "%%~a"=="%%k" set "known=1"
  if not defined known (echo native\build: unknown argument %%~a; it takes wheelhouse, watcher, meta and release 1>&2 & exit /b 2)
  if "%%~a"=="release" (set "suffix=-release" & set "config=!config! -c flotilla.release=true") else set "%%~a=1"
)
if not defined wheelhouse if not defined watcher if not defined meta set "wheelhouse=1"
if defined wheelhouse set "watcher=1"
if defined WHEELHOUSE_CFLAGS set config=!config! -c "wheelhouse.cflags=%WHEELHOUSE_CFLAGS%"
for /f %%i in ('git rev-parse HEAD 2^>nul') do set "config=!config! -c flotilla.tree_commit=%%i"

bash buck2/fetch-tools.sh || exit /b 1
set "PATH=%root%\.tools\bin;%PATH%"
set "out=%root%\wheelhouse\build"
if not exist "%out%" mkdir "%out%"
if defined meta (
  buck2 build --materializations all !config! //wheelhouse:generated --out "%root%\wheelhouse\native\src" || exit /b 1
)
if defined watcher (
  buck2 build --materializations all !config! //wheelhouse:wheelhouse-git-watcher-bin-wheelhouse-git-watcher --out "%out%\wheelhouse-git-watcher.exe" || exit /b 1
)
if defined wheelhouse (
  buck2 build --materializations all !config! //wheelhouse:wheelhouse-windows%suffix% || exit /b 1
  set "app="
  for /f "delims=" %%i in ('buck2 build --materializations all !config! //wheelhouse:wheelhouse-windows%suffix% --show-full-simple-output 2^>nul') do set "app=%%i"
  if not defined app exit /b 1
  rem Copy only what changed: a running wheelhouse.exe holds its DLLs open.
  for %%f in ("!app!\*") do fc /b "%%f" "%out%\%%~nxf" >nul 2>&1 || copy /y "%%f" "%out%" >nul || exit /b 1
)
