@echo off
rem Build de Zip: `cargo xtask build` desde la raíz del proyecto.
rem   - Pone las DLL de FidelityFX en fidelityfx\ si falta alguna.
rem   - Compila zip y zip-launcher en release.
rem   - Copia zip-launcher.exe a la raíz.
rem Los argumentos pasan a xtask: `build.cmd --diag` compila también la build de diagnóstico.
rem Con doble clic, al terminar espera y ofrece abrir el launcher.
setlocal
chcp 65001 >nul
cd /d "%~dp0"

rem ¿Abierto con doble clic? El Explorador lo lanza como cmd /c ""ruta\build.cmd" ",
rem con un espacio antes de la última comilla que PowerShell o cmd no ponen.
setlocal EnableDelayedExpansion
set "TAIL=!cmdcmdline:~-2!"
set "CLICKED="
if "!TAIL:~0,1!"==" " set "CLICKED=1"
endlocal & set "CLICKED=%CLICKED%"

where cargo >nul 2>nul
if errorlevel 1 (
    echo No se encuentra cargo. Instala Rust desde https://rustup.rs y vuelve a intentarlo.
    goto :fail
)

rem Un zip-launcher.exe o zip.exe abierto impide reemplazarlo.
:busy
set "BUSY="
for %%P in (zip-launcher.exe zip.exe) do (
    tasklist /fi "imagename eq %%P" /nh 2>nul | find /i "%%P" >nul && set "BUSY=%%P"
)
if defined BUSY (
    echo %BUSY% está abierto: ciérralo para poder reemplazarlo.
    if not defined CLICKED goto :fail
    pause
    goto :busy
)

echo ^> cargo xtask build %*
cargo xtask build %*
if errorlevel 1 goto :fail

echo.
echo Build terminado.
if defined CLICKED (
    choice /c SN /n /m "¿Abrir el launcher ahora? [S/N] "
    if not errorlevel 2 start "" "%~dp0zip-launcher.exe"
)
exit /b 0

:fail
echo.
echo El build no terminó: revisa los mensajes de arriba.
if defined CLICKED pause
exit /b 1
