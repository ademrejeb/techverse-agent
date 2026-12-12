@echo off
setlocal
cd /d "%~dp0.."
if not exist target\release\tv.exe (
  echo TechVerse Agent is not built. Run: cargo build --release -p tv-cli
  exit /b 1
)
target\release\tv.exe serve
