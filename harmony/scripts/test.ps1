param(
  [string]$DevEcoHome = 'C:\Program Files\Huawei\DevEco Studio'
)

$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$env:JAVA_HOME = Join-Path $DevEcoHome 'jbr'
if ([string]::IsNullOrWhiteSpace($env:DEVECO_SDK_HOME)) {
  $env:DEVECO_SDK_HOME = Join-Path $DevEcoHome 'sdk'
}
$env:Path = "$env:JAVA_HOME\bin;$env:Path"
$hvigor = Join-Path $DevEcoHome 'tools\hvigor\bin\hvigorw.bat'
Push-Location $projectRoot
try {
  & $hvigor test --no-daemon --type-check
  if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
  }
  # Hvigor may exit 0 even when Hypium reports assertion failures.
  $resultPath = Join-Path $projectRoot 'entry\.test\default\intermediates\test\coverage_data\test_result.txt'
  if (-not (Test-Path -LiteralPath $resultPath)) {
    throw 'Hypium result file is missing; BUILD SUCCESSFUL is not test evidence.'
  }
  $results = @(Get-Content -LiteralPath $resultPath | Where-Object { $_ -match '^result=' })
  if ($results.Count -eq 0 -or @($results | Where-Object { $_ -ne 'result=Success' }).Count -gt 0) {
    throw 'Hypium reported failed or incomplete tests. Inspect the local test report.'
  }
  Write-Host "Hypium assertions passed: $($results.Count)"
} finally {
  Pop-Location
}
