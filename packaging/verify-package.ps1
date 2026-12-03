<#
    Verify this copy of the tether app, and stop Windows warning about it.

    Two things, in this order:

    1. Check every file against SHA256SUMS.txt, which was written when this
       package was built. If anything has been changed since — by a bad
       download, or by somebody else — this stops.
    2. Clear the "mark of the web" on the files, which is what makes Windows
       Defender SmartScreen warn about an unsigned program.

    It will not sign anything, and it does not pretend the program is trusted.
    It checks that you have the file that was published, which is the question
    SmartScreen is asking, and then answers it.

    Usage, from the folder you extracted:
        powershell -ExecutionPolicy Bypass -File .\verify-package.ps1
#>

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$manifest = Join-Path $root 'SHA256SUMS.txt'

if (-not (Test-Path $manifest)) {
    Write-Host "SHA256SUMS.txt is missing; this is not a complete package." -ForegroundColor Red
    exit 1
}

Write-Host "Checking files against SHA256SUMS.txt..."
$bad = 0
$checked = 0
foreach ($line in Get-Content $manifest) {
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    $parts = $line -split '\s+', 2
    if ($parts.Count -ne 2) { continue }
    $expected = $parts[0].Trim().ToLower()
    $relative = $parts[1].Trim()
    $path = Join-Path $root $relative

    if (-not (Test-Path -LiteralPath $path)) {
        Write-Host "  MISSING  $relative" -ForegroundColor Red
        $bad++
        continue
    }

    $actual = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLower()
    $checked++
    if ($actual -ne $expected) {
        Write-Host "  CHANGED  $relative" -ForegroundColor Red
        Write-Host "           expected $expected"
        Write-Host "           actual   $actual"
        $bad++
    }
}

Write-Host "checked $checked file(s)"

if ($bad -gt 0) {
    Write-Host ""
    Write-Host "$bad file(s) do not match what was published. Do not run this copy." -ForegroundColor Red
    Write-Host "Download it again, and report it if the new copy is the same." -ForegroundColor Red
    exit 1
}

Write-Host "Every file matches. Clearing the mark of the web..."
Get-ChildItem -LiteralPath $root -Recurse -File | Unblock-File
Write-Host ""
Write-Host "Done. Windows will no longer warn about this folder." -ForegroundColor Green
Write-Host ""
Write-Host "What that warning was: the app is not code signed, so SmartScreen had"
Write-Host "nothing to vouch for it. docs\windows-warning.md explains it, and what"
Write-Host "signing would cost. Run tether-app.exe when you are ready."
