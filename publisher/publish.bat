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
if errorlevel 2 (
  echo.
  echo THE NEW RELEASE IS LIVE, but the publisher could not finish its bookkeeping.
  echo Players already get the new release. Read the error above, then double-click publish.bat again to tidy up.
  echo.
  pause
  exit /b 2
)
if errorlevel 1 (
  echo.
  echo PUBLISH FAILED. Players still get the previous release; nothing they download changed.
  echo Read the error above, fix it, and double-click publish.bat again.
  echo.
  pause
  exit /b 1
)
echo.
echo Publish finished. Players get the new release the next time they open the launcher.
echo.
pause
