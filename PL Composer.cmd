@echo off
rem PL Composer: the native Rust app (S374, his words 12-28: "converting it to rust"). One program, no web server.
rem Rebuild after editing native\src\ :  cd C:\dev\pl-composer\native && cargo build --release
set EXE=C:\dev\pl-composer\native\target\release\pl-composer-native.exe
if exist "%EXE%" (start "" "%EXE%") else (echo PL Composer is not built yet. Run: cd C:\dev\pl-composer\native ^&^& cargo build --release & pause)
