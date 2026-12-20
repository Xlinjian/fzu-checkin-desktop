@echo off
setlocal
chcp 65001 >nul
cd /d "%~dp0"
if exist "%~dp0福大晚点名.exe" (
  start "" "%~dp0福大晚点名.exe"
  exit /b 0
)
echo 未找到 福大晚点名.exe，请确认程序文件完整。
pause
endlocal
