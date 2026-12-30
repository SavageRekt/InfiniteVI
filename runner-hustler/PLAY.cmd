@echo off
rem The one file to start. The first time it makes what the game needs, out of your own copy of the game and on this PC: its PC program
rem (bin\larp.exe) and its graphics programs (bin\render.pack). From Microsoft and NVIDIA themselves, after asking, it fetches the files of theirs.
rem Then it starts the game. When all of that is there already, it only starts the game.
rem   PLAY.cmd                          makes what is missing, and plays
rem   PLAY.cmd setup                    asks all questions again (another folder of the game, NVIDIA's files after all), and plays
rem   PLAY.cmd "<folder of the game>"   the same for this folder
rem Closed half way, it goes on from there the next time. SHADER_THREADS=<n> sets how many programs it makes at a time.
setlocal
title Hustler
rem What has to be made anew when a newer download of the port is unpacked over this one: then this number is another.
set "RELEASE=3"
set "HERE=%~dp0"
set "BIN=%HERE%bin"
set "MAKER=%HERE%bin\shadermaker.exe"
rem The program keeps nothing of the game inside the source tree, so from there the saves, the cache and the log go to a folder of their own.
set "KEEP=%HERE%"
if exist "%HERE%.larp-root" set "KEEP=%LOCALAPPDATA%\Hustler\"
set "GAME="
set "MADE="
if exist "%HERE%game-dir.txt" set /p GAME=<"%HERE%game-dir.txt"
if exist "%BIN%\made.txt" set /p MADE=<"%BIN%\made.txt"
if not "%~1"=="" goto make
if not "%MADE%"=="%RELEASE%" goto make
if not defined GAME goto make
if not exist "%GAME%\game_scarlett_master.exe" goto make
if not exist "%BIN%\larp.exe" goto make
if not exist "%BIN%\render.pack" goto make
"%MAKER%" has "%BIN%" direct3d
if not "%errorlevel%"=="0" goto make
goto play

:make
if not exist "%MAKER%" goto nomaker
if not exist "%BIN%\hustler.exe" goto nomaker
if not exist "%BIN%\hustler_game.dll" goto nomaker
for %%f in (vcruntime140.dll vcruntime140_1.dll msvcp140.dll) do if not exist "%SystemRoot%\System32\%%f" goto noruntime
echo Getting the game ready. This happens once: about ten minutes here, then the game says what else is to be prepared.
echo.
if "%~1"=="" goto known
if /i "%~1"=="setup" goto ask
set "GAME=%~1"
goto have
:known
rem (The folder of the last time is still right: no question.)
if defined GAME if exist "%GAME%\game_scarlett_master.exe" goto have
:ask
if defined GAME echo Your game was in "%GAME%". Press Enter if it still is.
set /p "GAME=Folder of your game (with game_scarlett_master.exe): "
if not defined GAME goto nogame
:have
set "GAME=%GAME:"=%"
if not defined GAME goto nogame
if "%GAME:~-1%"=="\" set "GAME=%GAME:~0,-1%"
if not exist "%GAME%\game_scarlett_master.exe" goto nogame
if not exist "%GAME%\shaders.rpf" goto noshaders

rem What is missing of other makers' files. All questions come before the work.
set "FETCH="
"%MAKER%" has "%BIN%" direct3d
if not "%errorlevel%"=="0" set "FETCH=direct3d"
"%MAKER%" has "%BIN%" nvidia
if "%errorlevel%"=="0" goto asked
echo.
echo DLSS, frame generation and Reflex work on NVIDIA RTX cards only. Their files are a download of 263 MB from NVIDIA.
call :yesno "Do you have an RTX card and want them (y or n, then Enter)? "
if "%YES%"=="1" set "FETCH=%FETCH% nvidia"
:asked
if not defined FETCH goto program
echo.
echo These files are not part of the port. They come from their makers, and their makers' licences count for them:
echo   Microsoft  https://www.nuget.org/packages/Microsoft.Direct3D.D3D12/1.620.2/License
echo   NVIDIA     https://github.com/NVIDIA-RTX/Streamline/blob/main/license.txt
echo              https://github.com/NVIDIA/DLSS/blob/main/LICENSE.txt
echo The licences are put beside the files too.
call :yesno "Do you accept them, and shall I fetch the files (y or n, then Enter)? "
if not "%YES%"=="1" goto notaken
echo.
echo Files of Microsoft and NVIDIA
"%MAKER%" fetch "%BIN%" %FETCH%
if not "%errorlevel%"=="0" goto failed

:program
echo.
echo The game's PC program
"%BIN%\hustler.exe" pc-program "%GAME%\game_scarlett_master.exe" "%BIN%\larp.exe" "d137"
if not "%errorlevel%"=="0" goto failed

echo.
echo The graphics programs
set "THREADS="
if defined SHADER_THREADS set "THREADS=--threads %SHADER_THREADS%"
"%MAKER%" make "%GAME%" "%BIN%\render.pack" --cache "%KEEP%cache" %THREADS%
if not "%errorlevel%"=="0" goto failed

rem (Not with echo: a folder's name may have an ampersand in it, and echo would end there. Between quotes it is only a name.)
<nul >"%HERE%game-dir.txt" set /p "=%GAME%"
>>"%HERE%game-dir.txt" echo.
>"%BIN%\made.txt" echo %RELEASE%
echo.
echo All is there. The game starts now.
echo The first time, it opens once to find out what it needs: go through its menu and start the story. It closes by itself when the world begins
echo to load. Then a window shows how everything is prepared, and behind that the game opens to be played.
echo.

:play
for /f "delims==" %%v in ('set LARP_ 2^>nul') do set "%%v="
set "LARP_GAME_DIR=%GAME%"
set "LARP_DATA_DIR=%KEEP%data"
set "LARP_CACHE_DIR=%KEEP%cache"
set "LARP_NO_MODS=1"
set "LARP_DSTORAGE_CACHE_GB=15"
rem The picture has the size of your main screen. Another one: 3840x2160, 2560x1440, 1920x1080, 1664x936 or 1280x720 in the place of auto.
set "LARP_RESOLUTION=auto"
rem With NVIDIA's files there DLSS is on. F10 has the rest: DLSS on or off and its mode, frame generation, Reflex, the frame rate and more.
if exist "%BIN%\dlss\nvngx_dlss.dll" set "LARP_PC_DLSS=1"
if exist "%BIN%\streamline\sl.interposer.dll" set "LARP_PC_STREAMLINE=1"
if not exist "%KEEP%data" mkdir "%KEEP%data"
if not exist "%KEEP%cache" mkdir "%KEEP%cache"
if not exist "%KEEP%logs" mkdir "%KEEP%logs"
rem (The log of the time before stays: after a crash one may start the game again before anybody has read it.)
if exist "%KEEP%logs\play.log" move /y "%KEEP%logs\play.log" "%KEEP%logs\play-before.log" >nul
echo Saves, cache and log: "%KEEP%"
echo The game's window comes up by itself.
cd /d "%HERE%"
"%BIN%\larp.exe" -skipToIIS > "%KEEP%logs\play.log" 2>&1
set "CODE=%errorlevel%"
if "%CODE%"=="0" exit /b 0
echo The game ended with code %CODE%. What it said is in "%KEEP%logs\play.log"
pause
exit /b %CODE%

:nogame
echo There is no game_scarlett_master.exe in that folder.
goto end
:noshaders
echo There is no shaders.rpf in that folder: the game is not whole.
goto end
:nomaker
echo Files of the port are missing in the folder bin: unpack the whole download again.
goto end
:noruntime
echo Microsoft's Visual C++ runtime is missing on this PC, and the game needs it. Get it from Microsoft, install it, and start PLAY.cmd again:
echo   https://aka.ms/vs/17/release/vc_redist.x64.exe
goto end
:notaken
echo Nothing was fetched and nothing was made. Without Microsoft's files the game cannot start.
goto end
:failed
echo.
echo It did not get done. What it said last is above. PLAY.cmd goes on from there when you start it again.
:end
pause
exit /b 1

rem (Not with choice: that one beeps at every other key.)
:yesno
set "YES="
for /l %%i in (1,1,20) do if not defined YES call :asks %1
exit /b 0
:asks
set "ANSWER="
set /p "ANSWER=%~1"
if not defined ANSWER exit /b 0
set "ANSWER=%ANSWER:"=%"
if /i "%ANSWER%"=="y" set "YES=1"
if /i "%ANSWER%"=="yes" set "YES=1"
if /i "%ANSWER%"=="n" set "YES=0"
if /i "%ANSWER%"=="no" set "YES=0"
exit /b 0
