@echo off
chcp 65001 >nul
cd /d "%~dp0"
if exist "target\release\ding-bot.exe" (
  "target\release\ding-bot.exe" %*
) else (
  cargo run --release -- %*
)
echo.
echo bot exited. press any key to close.
pause >nul
