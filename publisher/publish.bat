@echo off
rem 13th Pandemic pack publisher: double-click after updating the server's mods.
rem Reads publish.toml next to this file and asks no questions.
setlocal
cd /d "%~dp0"
if not exist "%~dp0publish.toml" (
  echo publish.toml was not found next to publish.bat.
  echo Copy publish.example.toml to publish.toml and fill in the three paths.
  echo.
  pause
  exit /b 1
)
if not exist "%~dp0pz13p-publish.exe" (
  echo pz13p-publish.exe was not found next to publish.bat.
  echo.
  pause
  exit /b 1
)
"%~dp0pz13p-publish.exe" publish --config "%~dp0publish.toml"
set "PZ_EXIT=%ERRORLEVEL%"
rem Compare exact codes: 0 = done, 2 = live but bookkeeping failed, anything else
rem (1 = ordinary error, 101 = crash/panic, negative = Windows crash code) = failed.
if "%PZ_EXIT%"=="0" goto published
if "%PZ_EXIT%"=="2" goto live_incomplete
echo.
echo PUBLISH FAILED - exit code %PZ_EXIT%.
echo Read the error above. If it starts with "error:", players still get the previous release.
echo If there is no such line, the publisher crashed: run pz13p-publish.exe verify to see which release is live.
echo Fix the cause and double-click publish.bat again.
echo.
pause
exit /b %PZ_EXIT%

:live_incomplete
echo.
echo THE NEW RELEASE IS LIVE, but the publisher could not finish its bookkeeping.
echo Players already get the new release. Read the error above, then double-click publish.bat again to tidy up.
echo.
pause
exit /b 2

:published
echo.
echo Publish finished. Players get the new release the next time they open the launcher.
echo.
pause
