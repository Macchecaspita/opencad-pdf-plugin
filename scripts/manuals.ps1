# Genera i manuali d'uso di PDF Tools, uno per lingua: docs/manual_<lingua>.pdf.
#
# 1. Il plugin scrive le pagine HTML (docs/manual/<lingua>.html) con i testi
#    tradotti (src/manual.rs + i18n/<lingua>.json).
# 2. Chrome (o Edge) le stampa in PDF, con i font di Windows per tutte le scritture.
# 3. Il plugin va ricompilato dopo: i PDF sono incorporati (comando PT_MANUAL).
#
# Uso:  powershell -ExecutionPolicy Bypass -File scripts\manuals.ps1 [lingua ...]

param([Parameter(ValueFromRemainingArguments = $true)][string[]]$Langs)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

$browser = @(
    "$env:ProgramFiles\Google\Chrome\Application\chrome.exe",
    "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe",
    "$env:LOCALAPPDATA\Google\Chrome\Application\chrome.exe",
    "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe",
    "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $browser) { throw "Chrome o Edge non trovato." }

Write-Host "Pagine HTML..." -ForegroundColor Cyan
& cargo test --lib write_manual_pages -- --ignored --quiet
if ($LASTEXITCODE -ne 0) { throw "cargo test non riuscito." }

$pages = Get-ChildItem (Join-Path $Root 'docs\manual') -Filter '*.html'
if ($Langs) { $pages = $pages | Where-Object { $Langs -contains $_.BaseName } }
$chromeData = Join-Path $env:TEMP 'pdftools-manual-chrome'
# Chrome writes harmless warnings to stderr: do not treat them as errors.
$ErrorActionPreference = 'Continue'
foreach ($p in $pages) {
    $out = Join-Path $Root ("docs\manual_{0}.pdf" -f $p.BaseName)
    $url = 'file:///' + ($p.FullName -replace '\\', '/')
    Remove-Item $out -ErrorAction SilentlyContinue
    & $browser --headless=new --disable-gpu --no-pdf-header-footer --log-level=3 --user-data-dir="$chromeData" `
        "--print-to-pdf=$out" $url 2>$null | Out-Null
    if (-not (Test-Path $out) -or (Get-Item $out).Length -lt 1000) { throw "PDF non creato: $out" }
    Write-Host ("  {0,-6} {1,8:N0} byte" -f $p.BaseName, (Get-Item $out).Length)
}
Write-Host "Fatto. Ricompila il plugin per incorporare i manuali." -ForegroundColor Green
