@echo off
cd /d "%~dp0"
python -c "import openpyxl" 2>nul || python -m pip install --quiet openpyxl
start "" pythonw sc_stats.py
