# build_installer.ps1 — Builds Zalo-Rust and produces the standalone installer.
#
# SAFETY: This script NEVER deletes files or directories. It contains no calls to
# Remove-Item, del, rmdir, or any equivalent. It only compiles and packages.
#
# Steps:
#   1. Locate the Rust toolchain (adding %USERPROFILE%\.cargo\bin to PATH if needed).
#   2. cargo build --release
#   3. Ensure the app icon exists at assets\icon.ico (generated during build).
#   4. Ensure Inno Setup 6 is present (install via winget if missing).
#   5. Compile installer\zalo_rust.iss into dist\Zalo-Rust-Setup.exe.

[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$SkipInstaller
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $root

Write-Host "== Zalo-Rust build ==" -ForegroundColor Cyan

# --- 1. Ensure the Rust toolchain is on PATH ---------------------------------
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if (Test-Path (Join-Path $cargoBin 'cargo.exe')) {
    if ($env:Path -notlike "*$cargoBin*") {
        $env:Path = "$cargoBin;$env:Path"
    }
}

$cargo = Get-Command cargo.exe -ErrorAction SilentlyContinue
if (-not $cargo) {
    throw "cargo.exe not found. Install Rust (winget install Rustlang.Rustup) and reopen the terminal."
}
Write-Host ("Using cargo: " + $cargo.Source) -ForegroundColor DarkGray

# --- 2. Release build ---------------------------------------------------------
if (-not $SkipBuild) {
    Write-Host "`n[1/3] cargo build --release" -ForegroundColor Yellow
    & $cargo.Source build --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed with exit code $LASTEXITCODE"
    }
}

$exe = Join-Path $root 'target\release\zalo-manager.exe'
if (-not (Test-Path $exe)) {
    throw "Expected binary not found: $exe"
}
Write-Host ("Built: " + $exe) -ForegroundColor Green

# --- 3. Icon sanity check -----------------------------------------------------
$assetsDir = Join-Path $root 'assets'
if (-not (Test-Path $assetsDir)) {
    New-Item -ItemType Directory -Path $assetsDir | Out-Null
}
$iconPath = Join-Path $assetsDir 'icon.ico'
if (-not (Test-Path $iconPath)) {
    Write-Host "`nGenerating assets\icon.ico ..." -ForegroundColor Yellow
    # Delegate icon generation to the build script logic by running a tiny
    # cargo helper: the icon is embedded at compile time, so we simply rely on
    # the embedded resource. For the installer we need the standalone file, so
    # build it via the same procedural algorithm using .NET drawing (no dele).
    Add-Type -AssemblyName System.Drawing

    function New-RoundedRect {
        param([float]$X,[float]$Y,[float]$W,[float]$H,[float]$R)
        $path = New-Object System.Drawing.Drawing2D.GraphicsPath
        $d = $R * 2
        $path.AddArc($X, $Y, $d, $d, 180, 90)
        $path.AddArc($X + $W - $d, $Y, $d, $d, 270, 90)
        $path.AddArc($X + $W - $d, $Y + $H - $d, $d, $d, 0, 90)
        $path.AddArc($X, $Y + $H - $d, $d, $d, 90, 90)
        $path.CloseFigure()
        return $path
    }

    function New-ZaloIconImage {
        param([int]$Size)
        $bmp = New-Object System.Drawing.Bitmap($Size, $Size)
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
        $g.Clear([System.Drawing.Color]::Transparent)

        # Blue rounded tile with a subtle vertical gradient (#0068FF).
        $rect = New-Object System.Drawing.RectangleF(0, 0, $Size, $Size)
        $brush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
            $rect,
            [System.Drawing.Color]::FromArgb(255, 0, 104, 255),
            [System.Drawing.Color]::FromArgb(255, 0, 132, 255),
            [System.Drawing.Drawing2D.LinearGradientMode]::Vertical)
        $pad = [Math]::Max(1, $Size * 0.03)
        $path = New-RoundedRect $pad $pad ($Size - 2*$pad) ($Size - 2*$pad) ($Size * 0.22)
        $g.FillPath($brush, $path)

        # White chat bubble.
        $wb = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::White)
        $bx = $Size * 0.22; $by = $Size * 0.26; $bw = $Size * 0.56; $bh = $Size * 0.40
        $bubble = New-RoundedRect $bx $by $bw $bh ($Size * 0.12)
        $g.FillPath($wb, $bubble)
        # Tail.
        $tail = @(
            (New-Object System.Drawing.PointF(($Size*0.32), ($by+$bh-($Size*0.02)))),
            (New-Object System.Drawing.PointF(($Size*0.30), ($Size*0.80))),
            (New-Object System.Drawing.PointF(($Size*0.46), ($by+$bh-($Size*0.02))))
        )
        $g.FillPolygon($wb, $tail)
        # Three dots cut in blue.
        $db = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 0, 104, 255))
        $dotR = $Size * 0.035
        foreach ($dx in @(0.38, 0.50, 0.62)) {
            $cx = $Size * $dx; $cy = $by + $bh / 2
            $g.FillEllipse($db, ($cx - $dotR), ($cy - $dotR), ($dotR*2), ($dotR*2))
        }

        $g.Dispose()
        return $bmp
    }

    # Write a proper multi-size .ico by hand (PNG-compressed entries are fine for
    # Vista+; we use BMP entries for maximum compatibility).
    function Write-Ico {
        param([string]$Path, [int[]]$Sizes)
        $images = @()
        foreach ($s in $Sizes) {
            $bmp = New-ZaloIconImage $s
            $ms = New-Object System.IO.MemoryStream
            $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
            $images += ,@{ Size = $s; Bytes = $ms.ToArray() }
            $ms.Dispose(); $bmp.Dispose()
        }

        $fs = [System.IO.File]::Create($Path)
        $bw = New-Object System.IO.BinaryWriter($fs)
        $bw.Write([UInt16]0); $bw.Write([UInt16]1); $bw.Write([UInt16]$images.Count)
        $offset = 6 + 16 * $images.Count
        foreach ($img in $images) {
            $s = $img.Size
            $bw.Write([Byte]$(if ($s -ge 256) { 0 } else { $s }))
            $bw.Write([Byte]$(if ($s -ge 256) { 0 } else { $s }))
            $bw.Write([Byte]0); $bw.Write([Byte]0)
            $bw.Write([UInt16]1); $bw.Write([UInt16]32)
            $bw.Write([UInt32]$img.Bytes.Length)
            $bw.Write([UInt32]$offset)
            $offset += $img.Bytes.Length
        }
        foreach ($img in $images) { $bw.Write($img.Bytes) }
        $bw.Flush(); $bw.Close(); $fs.Close()
    }

    Write-Ico -Path $iconPath -Sizes 16,32,48,64,128,256
    Write-Host ("Icon written: " + $iconPath) -ForegroundColor Green
}

# --- 4. Ensure Inno Setup 6 ---------------------------------------------------
if (-not $SkipInstaller) {
    Write-Host "`n[2/3] Locating Inno Setup 6 ..." -ForegroundColor Yellow

    $isccCandidates = @(
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
    )
    $iscc = $isccCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1

    if (-not $iscc) {
        $iscc = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
    }

    if (-not $iscc) {
        Write-Host "Inno Setup 6 not found. Installing via winget ..." -ForegroundColor Yellow
        $winget = Get-Command winget.exe -ErrorAction SilentlyContinue
        if (-not $winget) {
            throw "winget not available. Please install Inno Setup 6 manually from https://jrsoftware.org/isdl.php"
        }
        & $winget.Source install --id JRSoftware.InnoSetup -e --accept-source-agreements --accept-package-agreements --silent
        Start-Sleep -Seconds 3
        $iscc = $isccCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
        if (-not $iscc) {
            $iscc = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
        }
    }

    if (-not $iscc) {
        throw "ISCC.exe still not found after installation attempt."
    }
    Write-Host ("Using ISCC: " + $iscc) -ForegroundColor DarkGray

    # --- 5. Compile installer -------------------------------------------------
    Write-Host "`n[3/3] Compiling installer ..." -ForegroundColor Yellow
    $issPath = Join-Path $root 'installer\zalo_rust.iss'
    if (-not (Test-Path $issPath)) {
        throw "Installer script not found: $issPath"
    }

    & $iscc $issPath
    if ($LASTEXITCODE -ne 0) {
        throw "ISCC failed with exit code $LASTEXITCODE"
    }

    $setup = Join-Path $root 'dist\Zalo-Rust-Setup.exe'
    if (Test-Path $setup) {
        $size = [Math]::Round((Get-Item $setup).Length / 1MB, 2)
        Write-Host ("`nInstaller ready: " + $setup + " (" + $size + " MB)") -ForegroundColor Green
    } else {
        throw "Installer was not produced at $setup"
    }
}

Write-Host "`nDone." -ForegroundColor Cyan
