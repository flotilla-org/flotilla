@echo off
setlocal enabledelayedexpansion
cd /D "%~dp0.."
set "root=%CD%\"
:restart

:: --- Usage Notes (2024/1/10) ------------------------------------------------
::
:: This is the Windows build script for the Wheelhouse project. It takes a list
:: of simple alphanumeric-only arguments which control (a) what is built,
:: (b) which compiler & linker are used, and (c) extra high-level build options.
:: By default, if no options are passed, then the "wheelhouse" app is built.
::
:: Below is a non-exhaustive list of possible ways to use the script:
:: `build wheelhouse`
:: `build wheelhouse clang`
:: `build wheelhouse release`
:: `build wheelhouse asan telemetry`
::
:: For a full list of possible build targets and their build command lines,
:: search for @build_targets in this file.
::
:: Below is a list of all possible non-target command line options:
::
:: - `asan`: enable address sanitizer
:: - `ubsan`: enable undefined-behavior sanitizer
:: - `telemetry`: enable RAD telemetry profiling support
:: - `spall`: enable spall profiling support

:: --- Unpack Arguments -------------------------------------------------------
for %%a in (%*) do set "%%~a=1"
if not "%msvc%"=="1" if not "%clang%"=="1" set msvc=1
if not "%release%"=="1" set debug=1
if "%debug%"=="1"   set release=0 && echo [debug mode]
if "%release%"=="1" set debug=0 && echo [release mode]
if "%msvc%"=="1"    set clang=0 && echo [msvc compile]
if "%clang%"=="1"   set msvc=0 && echo [clang compile]
if "%~1"==""                     echo [default mode, assuming `wheelhouse` build] && set wheelhouse=1
if "%~1"=="release" if "%~2"=="" echo [default mode, assuming `wheelhouse` build] && set wheelhouse=1

:: --- Unpack Command Line Build Arguments ------------------------------------
set auto_compile_flags=
set cleat_link=
if "%telemetry%"=="1"               set auto_compile_flags=%auto_compile_flags% -DPROFILE_TELEMETRY=1 && echo [telemetry profiling enabled]
if "%spall%"=="1"                   set auto_compile_flags=%auto_compile_flags% -DPROFILE_SPALL=1 && echo [spall profiling enabled]
if "%asan%"=="1"                    set auto_compile_flags=%auto_compile_flags% -fsanitize=address && echo [asan enabled]
if "%ubsan%"=="1"                   set auto_compile_flags=%auto_compile_flags% -fsanitize=undefined && echo [ubsan enabled]
if "%opengl%"=="1"                  set auto_compile_flags=%auto_compile_flags% -DR_BACKEND=R_BACKEND_OPENGL && echo [opengl render backend]
if "%dwarf%"=="1" if "%clang%"=="1" set auto_compile_flags=%auto_compile_flags% -gdwarf && echo [dwarf debug info]
if "%dwarf%"==""  if "%clang%"=="1" set auto_compile_flags=%auto_compile_flags% -gcodeview
if "%pgo%"=="1" (
  where llvm-profdata /q || echo llvm-profdata is not in the PATH || exit /b 1 
  if "%clang%"=="1" (
    if "%pgo_run%" == "1" (
      call llvm-profdata merge %LLVM_PROFILE_FILE% -output=%root%build\build.profdata || exit /b 1
      set auto_compile_flags=%auto_compile_flags% -fprofile-use=%root%build\build.profdata
      set pgo_run=0
    ) else (
      echo [pgo enabled]
      set auto_compile_flags=%auto_compile_flags% -fprofile-generate -mllvm -vp-counters-per-site=5
      set LLVM_PROFILE_FILE=%root%build\build.profraw
      set pgo_run=1
    )
  ) else (
    echo ERROR: PGO build is not supported with current compiler
    exit /b 1
  )
)
set cargo_profile=debug
set cargo_profile_flags=
if "%release%"=="1" (
  set cargo_profile=release
  set cargo_profile_flags=--release
)
if "%wheelhouse%"=="1" set cleat=1
if "%cleat%"=="1" (
  if "%WHEELHOUSE_CLEAT_DIR%"=="" (set cleat_dir=%root%..\cleat) else (set cleat_dir=%WHEELHOUSE_CLEAT_DIR%)
  if "%WHEELHOUSE_CLEAT_FEATURES%"=="" (set cleat_features=ghostty-vt) else (set cleat_features=%WHEELHOUSE_CLEAT_FEATURES%)
  for %%i in ("!cleat_dir!") do set "cleat_dir=%%~fi"
  set "cleat_manifest=!cleat_dir!\crates\cleat\Cargo.toml"
  set cleat_include_dir=!cleat_dir!\crates\cleat\include
  set cleat_feature_flags=
  if not "!cleat_features!"=="none" set cleat_feature_flags=--features "!cleat_features!"
  echo [cleat provider: !cleat_dir!]
  rem Cleat pins the bundled ConPTY (tools\conpty.toml, cleat ADR 0006). Its prepare
  rem script fetches and verifies that package once, and cleat's build.rs then stages
  rem conpty.dll, OpenConsole.exe and the licence beside cleat.dll for the copy below.
  if not exist "!cleat_dir!\tools\prepare-conpty.ps1" (echo [ERROR] !cleat_dir! has no tools\prepare-conpty.ps1 ^(Wheelhouse needs cleat with the bundled ConPTY, cleat PR 235^) && exit /b 1)
  powershell -NoProfile -ExecutionPolicy Bypass -File "!cleat_dir!\tools\prepare-conpty.ps1" >nul || (echo [ERROR] preparing the bundled ConPTY failed && exit /b 1)
  set "cleat_target_dir=%WHEELHOUSE_CLEAT_TARGET_DIR%"
  if not defined cleat_target_dir set "cleat_target_dir=%CARGO_TARGET_DIR%"
  if defined cleat_target_dir for %%i in ("!cleat_target_dir!") do set "cleat_target_dir=%%~fi"
  pushd "!cleat_dir!" || exit /b 1
  if not defined cleat_target_dir for /f "delims=" %%i in ('python "%root%tools\cargo_target.py" "!cleat_manifest!"') do set "cleat_target_dir=%%i"
  if not defined cleat_target_dir exit /b 1
  set "cleat_lib_dir=!cleat_target_dir!\!cargo_profile!"
  cargo build --manifest-path "!cleat_manifest!" -p cleat --target-dir "!cleat_target_dir!" --locked --no-default-features !cargo_profile_flags! !cleat_feature_flags! || exit /b 1
  popd
  rem cl accepts -I as well as /I, so one spelling serves both compilers; this must
  rem land in auto_compile_flags (not cl_common/clang_common) because the compile
  rem lines below snapshot those via immediate expansion
  set auto_compile_flags=!auto_compile_flags! -I"!cleat_include_dir!"
)

set core_link=
rem AccessKit (#948) is on unless WHEELHOUSE_ACCESSKIT=0.
set accesskit_package=
if not "%WHEELHOUSE_ACCESSKIT%"=="0" set accesskit_package=-p wheelhouse-accesskit
if "%wheelhouse%"=="1" (
  rem The core and the ingress are members of this repo's Cargo workspace (#440).
  if not "%WHEELHOUSE_ANDAMENTO_DIR%"=="" echo build.bat: ignoring WHEELHOUSE_ANDAMENTO_DIR: the core is in this repo now ^(#440^) 1>&2
  for /f "tokens=2" %%t in ('rustc -vV ^| findstr /b "host:"') do set core_target=%%t
  rem WHEELHOUSE_ANDAMENTO_TARGET_DIR stays a while as an alias for CARGO_TARGET_DIR.
  set "core_manifest=%root%crates\wheelhouse-ffi\Cargo.toml"
  set "core_target_dir=%WHEELHOUSE_ANDAMENTO_TARGET_DIR%"
  if not defined core_target_dir set "core_target_dir=%CARGO_TARGET_DIR%"
  if not defined core_target_dir for /f "delims=" %%i in ('python "%root%tools\cargo_target.py" "!core_manifest!"') do set "core_target_dir=%%i"
  if not defined core_target_dir exit /b 1
  for %%i in ("!core_target_dir!") do set "core_target_dir=%%~fi"
  set core_lib_dir=!core_target_dir!\!core_target!\!cargo_profile!
  rem DAILY_DRIVER_WATCHER: daily-driver.py relies on this build including the native git watcher.
  cargo build --manifest-path "!core_manifest!" -p wheelhouse-ffi -p wheelhouse-ingress !accesskit_package! -p wheelhouse-git-watcher --locked --target !core_target! --target-dir "!core_target_dir!" !cargo_profile_flags! || exit /b 1
  rem binnacle.h comes with the binnacle-ffi the core links (#506).
  for /f "delims=" %%i in ('python "%root%tools\binnacle-include.py"') do set binnacle_include=%%i
  set auto_compile_flags=!auto_compile_flags! -I"%root%crates\wheelhouse-ffi\include" -I"%root%crates\wheelhouse-ingress\include" -I"!binnacle_include!"
  set core_link="!core_lib_dir!\wheelhouse_ffi.dll.lib" "!core_lib_dir!\wheelhouse_ingress.dll.lib"
  if defined accesskit_package set auto_compile_flags=!auto_compile_flags! -DWHEELHOUSE_ACCESSKIT=1 -I"%root%crates\wheelhouse-accesskit\include"
  if defined accesskit_package set core_link=!core_link! "!core_lib_dir!\wheelhouse_accesskit.dll.lib"
  python tools\embed-sidebar-fixture.py || exit /b 1
)

set jackstay_link=
if "%wheelhouse%"=="1" (
  if "%WHEELHOUSE_JACKSTAY_DIR%"=="" (set jackstay_dir=%root%..\jackstay) else (set jackstay_dir=%WHEELHOUSE_JACKSTAY_DIR%)
  set "jackstay_manifest=!jackstay_dir!\crates\jackstay\Cargo.toml"
  set "jackstay_target_dir=%WHEELHOUSE_JACKSTAY_TARGET_DIR%"
  if not defined jackstay_target_dir for /f "delims=" %%i in ('python "%root%tools\cargo_target.py" "!jackstay_manifest!"') do set "jackstay_target_dir=%%i"
  if not defined jackstay_target_dir exit /b 1
  for %%i in ("!jackstay_target_dir!") do set "jackstay_target_dir=%%~fi"
  set jackstay_lib_dir=!jackstay_target_dir!\!cargo_profile!
  echo [jackstay: !jackstay_dir!]
  rem Jackstay views connect by Local Endpoint (ADR 0011): named pipes on Windows.
  rem backend-windows adds the D3D11 frame calls (C ABI 0.10+) the view imports.
  if not exist "!jackstay_dir!\crates\jackstay\include\jackstay_handshake.h" (echo [ERROR] no Jackstay checkout at !jackstay_dir! ^(set WHEELHOUSE_JACKSTAY_DIR^) && exit /b 1)
  cargo build --manifest-path "!jackstay_manifest!" -p jackstay --features backend-windows --locked --target-dir "!jackstay_target_dir!" !cargo_profile_flags! || exit /b 1
  set auto_compile_flags=!auto_compile_flags! -DWHEELHOUSE_JACKSTAY=1 -I"!jackstay_dir!\crates\jackstay\include"
  set jackstay_link="!jackstay_lib_dir!\jackstay.dll.lib"
)

:: --- Compile/Link Line Definitions ------------------------------------------
set cl_common=     /I..\native\src\ /I..\local\ /nologo /FC /Z7 /Zc:preprocessor /utf-8
set cl_debug=      call cl /Od /Ob1 /DBUILD_DEBUG=1 %cl_common% %auto_compile_flags%
set cl_release=    call cl /O2 /DBUILD_DEBUG=0 %cl_common% %auto_compile_flags%
set cl_link=       /link /MANIFEST:EMBED /INCREMENTAL:NO /pdbaltpath:%%%%_PDB%%%% /NATVIS:"%root%native\src\natvis\base.natvis" /noexp /nocoffgrpinfo /opt:ref /opt:icf
set cl_out=        /out:
set cl_obj_out=    /Fo:
set cl_linker=     
set clang_common=  -I..\native\src\ -I..\local\ -fdiagnostics-absolute-paths -Wall -Wno-unknown-warning-option -Wno-missing-braces -Wno-unused-function -Wno-unused-parameter -Wno-writable-strings -Wno-missing-field-initializers -Wno-unused-value -Wno-unused-variable -Wno-unused-local-typedef -Wno-deprecated-register -Wno-deprecated-declarations -Wno-unused-but-set-variable -Wno-single-bit-bitfield-constant-conversion -Wno-compare-distinct-pointer-types -Wno-initializer-overrides -Wno-incompatible-pointer-types-discards-qualifiers -Xclang -flto-visibility-public-std -D_USE_MATH_DEFINES -Dstrdup=_strdup -Dgnu_printf=printf -ferror-limit=10000 -mcx16 -msha
set clang_debug=   call clang -g -O0 -DBUILD_DEBUG=1 -D_DEBUG %clang_common% %auto_compile_flags%
set clang_release= call clang -g -O2 -DBUILD_DEBUG=0 -DNDEBUG %clang_common% %auto_compile_flags%
set clang_link=    -fuse-ld=lld -Xlinker /MANIFEST:EMBED -Xlinker /pdbaltpath:%%%%_PDB%%%% -Xlinker /NATVIS:"%root%native\src\natvis\base.natvis" -Xlinker /opt:ref -Xlinker /opt:noicf
set clang_out=     -o
set clang_obj_out= -o
set clang_linker=  -Xlinker
rem rust cdylibs on windows produce cleat.dll + import lib cleat.dll.lib
if "%cleat%"=="1" if "%msvc%"=="1"  set cleat_link=/LIBPATH:"!cleat_lib_dir!" cleat.dll.lib
if "%cleat%"=="1" if "%clang%"=="1" set cleat_link=-L"!cleat_lib_dir!" -lcleat.dll

:: --- Per-Build Settings -----------------------------------------------------
set link_icon=logo.res
if "%msvc%"=="1"    set linker=%cl_linker%
if "%clang%"=="1"   set linker=%clang_linker%
if "%msvc%"=="1"    set only_compile=/c
if "%clang%"=="1"   set only_compile=-c
if "%msvc%"=="1"    set EHsc=/EHsc
if "%clang%"=="1"   set EHsc=
if "%msvc%"=="1"    set no_aslr=/DYNAMICBASE:NO
if "%clang%"=="1"   set no_aslr=-Wl,/DYNAMICBASE:NO
if "%msvc%"=="1"    set rc=call rc
if "%clang%"=="1"   set rc=call llvm-rc
if "%msvc%"=="1"    set link_dll=/link /DLL
if "%clang%"=="1"   set link_dll=-Xlinker -DLL

:: --- Choose Compile/Link Lines ----------------------------------------------
if "%msvc%"=="1"      set compile_debug=%cl_debug%
if "%msvc%"=="1"      set compile_release=%cl_release%
if "%msvc%"=="1"      set compile_link=%cl_link%
if "%msvc%"=="1"      set out=%cl_out%
if "%msvc%"=="1"      set obj_out=%cl_obj_out%
if "%clang%"=="1"     set compile_debug=%clang_debug%
if "%clang%"=="1"     set compile_release=%clang_release%
if "%clang%"=="1"     set compile_link=%clang_link%
if "%clang%"=="1"     set out=%clang_out%
if "%clang%"=="1"     set obj_out=%clang_obj_out%
if "%debug%"=="1"     set compile=%compile_debug%
if "%release%"=="1"   set compile=%compile_release%
rem The embedded-data object is shared by every build mode and option, so it
rem compiles without auto_compile_flags (sanitizers, PGO instrumentation).
if "%msvc%"=="1"      set compile_embed=call cl /Od %cl_common%
if "%clang%"=="1"     set compile_embed=call clang -O0 %clang_common%

:: --- Prep Directories -------------------------------------------------------
if not exist build mkdir build
if not exist local mkdir local

:: --- Produce Logo Icon File -------------------------------------------------
pushd build
%rc% /nologo /fo logo.res ..\data\logo.rc || exit /b 1
popd

:: --- Get Current Git Commit Id ----------------------------------------------
for /f %%i in ('call git describe --always --dirty')   do set compile=%compile% -DBUILD_GIT_HASH=\"%%i\"
for /f %%i in ('call git rev-parse HEAD')              do set compile=%compile% -DBUILD_GIT_HASH_FULL=\"%%i\"

:: --- Build & Run Metaprogram ------------------------------------------------
pushd build
if "%meta%"=="1" (
  echo [building metagen]
  %compile_debug% ..\native\src\metagen\metagen_main.c %compile_link% %out%metagen.exe || exit /b 1
)
if "%no_meta%"=="" if exist metagen.exe (
  echo [running metagen]
  rem .\ because cmd skips the current directory under NoDefaultCurrentDirectoryInExePath
  .\metagen.exe || exit /b 1
)
popd

:: --- Build Everything (@build_targets) --------------------------------------
pushd build
set docking_tests=
if "%CI%"=="true" set docking_tests=1
if "%WHEELHOUSE_DOCKING_TESTS%"=="1" set docking_tests=1
if "%wheelhouse%"=="1" if "%docking_tests%"=="1" python ..\tools\test-docking.py "!core_lib_dir!" || exit /b 1
rem fontique's font picks beside DirectWrite's (#560): the tables it prints are
rem docs\research\fontique-parity.md's evidence. It uses no Hegel, so
rem HEGEL_C_LIB_DIR skips building Hegel's engine.
if "%wheelhouse%"=="1" if "%docking_tests%"=="1" (
  set "HEGEL_C_LIB_DIR=!core_target_dir!"
  cargo test --manifest-path "%root%crates\wheelhouse-text\Cargo.toml" -p wheelhouse-text --test parity --locked --target !core_target! --target-dir "!core_target_dir!" !cargo_profile_flags! -- --ignored --nocapture || exit /b 1
)
rem The embedded fonts and icon (~15 MB of generated byte arrays) are their own
rem object, rebuilt only when their sources change. Metagen rewrites them on every
rem run, so compare contents with the copies the last compile kept, not times.
set embed_stale=
if not exist shell_embed.obj set embed_stale=1
fc /b ..\native\src\shell\shell_embed.c shell_embed.c.last >nul 2>&1 || set embed_stale=1
fc /b ..\native\src\shell\generated\shell.embed.meta.c shell.embed.meta.c.last >nul 2>&1 || set embed_stale=1
if "%wheelhouse%"=="1" if "%embed_stale%"=="1" (
  echo [compiling embedded data]
  %compile_embed% %only_compile% ..\native\src\shell\shell_embed.c %obj_out%shell_embed.obj || exit /b 1
  copy /y ..\native\src\shell\shell_embed.c shell_embed.c.last >nul || exit /b 1
  copy /y ..\native\src\shell\generated\shell.embed.meta.c shell.embed.meta.c.last >nul || exit /b 1
)
if "%wheelhouse%"=="1"                    set didbuild=1 && %compile% ..\native\src\uishell\uishell_main.c shell_embed.obj            %compile_link% %link_icon% %cleat_link% %core_link% %jackstay_link% %out%wheelhouse.exe || exit /b 1
if "%wheelhouse%"=="1" if "%cleat%"=="1"  copy /y "!cleat_lib_dir!\cleat.dll" . >nul || exit /b 1
rem cleat.dll imports ghostty-vt.dll when built with the ghostty-vt feature; without it
rem next to the exe the loader fails and the app hangs at start with no window
if "%wheelhouse%"=="1" if "%cleat%"=="1" if not "!cleat_features:ghostty-vt=!"=="!cleat_features!" (
  copy /y "!cleat_lib_dir!\ghostty-vt.dll" . >nul || (echo [ERROR] missing !cleat_lib_dir!\ghostty-vt.dll ^(prepare Ghostty in the cleat checkout^) && exit /b 1)
)
rem Cleat loads conpty.dll only from the host exe's directory and only with
rem OpenConsole.exe beside it; otherwise in-process panes fall back to the inbox
rem ConPTY, which drops Kitty graphics. Identical files are left alone so a rebuild
rem succeeds while a running wheelhouse.exe still holds them open.
if "%wheelhouse%"=="1" if "%cleat%"=="1" for %%f in (conpty.dll OpenConsole.exe conpty-LICENSE.txt) do (
  if not exist "!cleat_lib_dir!\%%f" (echo [ERROR] missing !cleat_lib_dir!\%%f ^(cleat did not stage the bundled ConPTY^) && exit /b 1)
  fc /b "!cleat_lib_dir!\%%f" "%%f" >nul 2>&1 || copy /y "!cleat_lib_dir!\%%f" . >nul || (echo [ERROR] copying %%f failed && exit /b 1)
)
if "%wheelhouse%"=="1" copy /y "!core_lib_dir!\wheelhouse_ffi.dll" . >nul
if "%wheelhouse%"=="1" copy /y "!core_lib_dir!\wheelhouse_ingress.dll" . >nul
if "%wheelhouse%"=="1" if defined accesskit_package copy /y "!core_lib_dir!\wheelhouse_accesskit.dll" . >nul
if "%wheelhouse%"=="1" copy /y "!jackstay_lib_dir!\jackstay.dll" . >nul || (echo [ERROR] copying jackstay.dll failed && exit /b 1)
popd

:: --- Warn On No Builds ------------------------------------------------------
if "%didbuild%"=="" (
  echo [WARNING] no valid build target specified; must use build target names as arguments to this script, like `build wheelhouse`.
  exit /b 1
)
