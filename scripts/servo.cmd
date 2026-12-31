@echo off
setlocal
if not defined RUSTUP_TOOLCHAIN set "RUSTUP_TOOLCHAIN=1.99.1"
if not defined OCTANE_LLVM set "OCTANE_LLVM=%~dp0..\.runtime\llvm\bin"
if not exist "%OCTANE_LLVM%\lld-link.exe" (
    echo Set OCTANE_LLVM to the directory containing clang-cl.exe, lld-link.exe and libclang.dll. 1>&2
    exit /b 1
)
if not defined VSINSTALLDIR (
    set "OCTANE_VS=C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools"
    call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul
    if errorlevel 1 exit /b 1
)
set "PATH=%OCTANE_LLVM%;%VSINSTALLDIR%Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin;%VSINSTALLDIR%Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja;%PATH%"
set "LIBCLANG_PATH=%OCTANE_LLVM%"
set "CC_x86_64_pc_windows_msvc=clang-cl.exe"
set "CXX_x86_64_pc_windows_msvc=clang-cl.exe"
set "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=lld-link.exe"
set "RUSTC_BOOTSTRAP=crown,script,script_webcrypto,script_webgpu,script_bindings,style_tests,mozjs,mozjs_sys"
set "SERVO_STYLE_THREAD_STACK_SIZE_KB=8192"
set "CARGO_TARGET_DIR=%~dp0..\target\servo"
if not defined CARGO_BUILD_JOBS set "CARGO_BUILD_JOBS=2"
if not defined GSTREAMER_1_0_ROOT_MSVC_X86_64 set "GSTREAMER_1_0_ROOT_MSVC_X86_64=%~dp0..\servo\target\dependencies\gstreamer\1.0\msvc_x86_64"
set "PATH=%GSTREAMER_1_0_ROOT_MSVC_X86_64%\bin;%PATH%"
cargo %*
exit /b %errorlevel%
