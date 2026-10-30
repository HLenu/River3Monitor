@echo off
setlocal enabledelayedexpansion
cd /d "%~dp0.."

echo ============================================================
echo   睿3 供电监控 · 一键打包（源码 -^> PyInstaller -^> 安装包）
echo ============================================================
echo.

rem ---------- 0. 找 Python ----------
set "PY="
if defined VIRTUAL_ENV if exist "%VIRTUAL_ENV%\Scripts\python.exe" set "PY=%VIRTUAL_ENV%\Scripts\python.exe"
if not defined PY for /f "delims=" %%i in ('py -3 -c "import sys;print(sys.executable)" 2^>nul') do set "PY=%%i"
if not defined PY (
  for /f "delims=" %%i in ('where python 2^>nul') do if not defined PY set "PY=%%i"
)
if not defined PY (
  echo [错误] 找不到 Python。请先安装 Python 3.11+ 并加入 PATH。
  exit /b 1
)
echo [1/6] 使用 Python: %PY%
"%PY%" -c "import sys;print('Python', sys.version.split()[0])"

rem ---------- 1. 安装依赖（国内直连镜像优先） ----------
echo.
echo [2/6] 安装/更新依赖（PySide6 / QFluentWidgets / PyInstaller）...
set "PIP_ARGS=--disable-pip-version-check -q"
set "MIRROR=-i https://pypi.tuna.tsinghua.edu.cn/simple --trusted-host pypi.tuna.tsinghua.edu.cn"
"%PY%" -m pip install %PIP_ARGS% %MIRROR% -r build\requirements.txt
if errorlevel 1 (
  echo      清华镜像安装失败，改用阿里云镜像重试...
  "%PY%" -m pip install %PIP_ARGS% -i https://mirrors.aliyun.com/pypi/simple --trusted-host mirrors.aliyun.com -r build\requirements.txt
)
if errorlevel 1 (
  echo [错误] 依赖安装失败，请检查网络。
  exit /b 1
)

rem ---------- 2. 自检 ----------
echo.
echo [3/6] 运行自检...
"%PY%" -B -m unittest discover -s tests -q
if errorlevel 1 (
  echo [错误] 单元测试失败，已中止打包。
  exit /b 1
)
"%PY%" -B ecoflow_monitor.py -c config.example.toml selftest
if errorlevel 1 (
  echo [错误] 自检失败，已中止打包。
  exit /b 1
)

rem ---------- 3. PyInstaller ----------
echo.
echo [4/6] PyInstaller 打包（onedir）...
rem 不结束已安装的监控进程；产物被占用时中止构建。
if exist dist\River3Monitor rmdir /s /q dist\River3Monitor
if exist dist\River3Monitor (
  echo [警告] 无法删除旧的 dist\River3Monitor（可能仍在运行），请先关闭程序再试。
  exit /b 1
)
if exist build\River3Monitor rmdir /s /q build\River3Monitor

rem 【关键】用「干净 PATH」调用 PyInstaller：
rem 构建机 PATH 里若有第三方运行时目录（Codex 内置 poppler / PyCharm / node 等），
rem PyInstaller 会按文件名把它们的 DLL（icuuc.dll、ucrtbase.dll、api-ms-win-*.dll…）
rem 当作依赖收进 _internal，运行时遮蔽 System32 的正确 DLL，
rem 导致 "DLL load failed while importing QtCore: 找不到指定的程序"。
set "PATH_BAK=%PATH%"
set "PYDIR="
for %%i in ("%PY%") do set "PYDIR=%%~dpi"
set "PATH=%SystemRoot%\System32;%SystemRoot%;%SystemRoot%\System32\Wbem"
if defined PYDIR set "PATH=%PYDIR%;%PATH%"
"%PY%" -m PyInstaller --clean --noconfirm --distpath dist --workpath build\_work build\River3Monitor.spec
set "PYINSTALLER_RC=%errorlevel%"
set "PATH=%PATH_BAK%"
if not "%PYINSTALLER_RC%"=="0" (
  echo [错误] PyInstaller 打包失败（退出码 %PYINSTALLER_RC%）。
  echo        若提示「DLL 污染」，请检查系统 PATH 中的第三方运行时目录。
  exit /b 1
)
if not exist "dist\River3Monitor\River3Monitor.exe" (
  echo [错误] 未生成 dist\River3Monitor\River3Monitor.exe
  exit /b 1
)
echo      已生成: dist\River3Monitor\River3Monitor.exe

echo.
echo [4.5/6] 净化与隐私校验（删除个人数据/测试日志，并全文校验序列号与账号）...
"%PY%" build\sanitize.py "dist\River3Monitor" "config.toml"
if errorlevel 1 (
  echo [错误] 隐私校验未通过：产物中发现了账号/序列号/日志，已中止打包。
  exit /b 1
)

rem ---------- 4. Inno Setup ----------
echo.
echo [5/6] 检查 Inno Setup...
if defined ISCC if not exist "%ISCC%" set "ISCC="
for %%p in (
  "%ProgramFiles(x86)%\Inno Setup 6\ISCC.exe"
  "%ProgramFiles%\Inno Setup 6\ISCC.exe"
  "%ProgramFiles(x86)%\Inno Setup 7\ISCC.exe"
  "%ProgramFiles%\Inno Setup 7\ISCC.exe"
  "%LOCALAPPDATA%\Programs\Inno Setup 6\ISCC.exe"
) do if not defined ISCC if exist %%p set "ISCC=%%~p"

if not defined ISCC (
  echo      未检测到 Inno Setup，尝试自动安装...
  where winget >nul 2>nul
  if not errorlevel 1 (
    echo      winget 安装 Inno Setup（微软 CDN，国内一般可直连）...
    winget install --id JRSoftware.InnoSetup -e --accept-package-agreements --accept-source-agreements --silent
  ) else (
    echo      未找到 winget，尝试从镜像下载官方安装包...
    set "URL1=https://mirrors.tuna.tsinghua.edu.cn/github-release/jrsoftware/issrc/LatestRelease/innosetup-6.4.3.exe"
    set "URL2=https://ghproxy.net/https://github.com/jrsoftware/issrc/releases/download/is-6_4_3/innosetup-6.4.3.exe"
    set "URL3=https://files.jrsoftware.org/is/6/innosetup-6.4.3.exe"
    echo        尝试: !URL1!
    "%PY%" -c "import urllib.request,sys;urllib.request.urlretrieve('!URL1!','build\\innosetup.exe')" 2>nul
    if not exist build\innosetup.exe "%PY%" -c "import urllib.request;urllib.request.urlretrieve('!URL2!','build\\innosetup.exe')" 2>nul
    if not exist build\innosetup.exe "%PY%" -c "import urllib.request;urllib.request.urlretrieve('!URL3!','build\\innosetup.exe')" 2>nul
    if exist build\innosetup.exe (
      echo        静默安装 Inno Setup...
      build\innosetup.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP-
    )
  )
  for %%p in (
    "%ProgramFiles(x86)%\Inno Setup 6\ISCC.exe"
    "%ProgramFiles%\Inno Setup 6\ISCC.exe"
    "%ProgramFiles(x86)%\Inno Setup 7\ISCC.exe"
    "%ProgramFiles%\Inno Setup 7\ISCC.exe"
    "%LOCALAPPDATA%\Programs\Inno Setup 6\ISCC.exe"
  ) do if not defined ISCC if exist %%p set "ISCC=%%~p"
)

if not defined ISCC (
  echo.
  echo [错误] 未找到 Inno Setup，无法生成安装包。
  echo        手动安装后重新运行本脚本即可：
  echo          winget install --id JRSoftware.InnoSetup -e
  echo        或从 https://jrsoftware.org/isdl.php 下载安装。
  echo        程序目录已可用: dist\River3Monitor\
  exit /b 1
)

echo      使用: %ISCC%
echo.
echo [6/6] 生成安装包...
rem Inno 官方安装包不含简体中文语言文件，本地缺失时自动下载（失败则只有英文界面）
if not exist "build\languages\ChineseSimplified.isl" (
  if not exist "build\languages" mkdir "build\languages"
  echo      未找到中文语言文件，尝试下载（GitHub 直连）...
  "%PY%" -c "import urllib.request;urllib.request.urlretrieve('https://raw.githubusercontent.com/jrsoftware/issrc/main/Files/Languages/ChineseSimplified.isl','build/languages/ChineseSimplified.isl')" 2>nul
  if exist "build\languages\ChineseSimplified.isl" (
    echo      已下载中文语言文件。
  ) else (
    echo      [提示] 下载失败，安装包将只有英文界面（不影响安装）。
  )
)
"%ISCC%" /Qp build\installer.iss
if errorlevel 1 (
  echo [错误] Inno Setup 编译失败。
  exit /b 1
)

echo.
echo ============================================================
echo   完成！
echo   程序目录 : dist\River3Monitor\
echo   安装包   : dist\River3Monitor-*-setup.exe
echo ============================================================
dir /b dist\*setup.exe 2>nul
exit /b 0
