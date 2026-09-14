param(
  [string]$Platform = 'linux/amd64'
)

$ErrorActionPreference = 'Stop'

$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$packageJsonPath = Join-Path $repoRoot 'desktop\package.json'
$dockerfilePath = Join-Path $repoRoot 'Dockerfile.linux'

if (-not (Test-Path -LiteralPath $packageJsonPath)) {
  throw "Desktop package metadata was not found: $packageJsonPath"
}

if (-not (Test-Path -LiteralPath $dockerfilePath)) {
  throw "Linux Dockerfile was not found: $dockerfilePath"
}

$packageJson = Get-Content -LiteralPath $packageJsonPath -Raw | ConvertFrom-Json
$version = [string]$packageJson.version
if ([string]::IsNullOrWhiteSpace($version)) {
  throw 'Desktop version is empty.'
}

$allowedOutputRoot = [System.IO.Path]::GetFullPath(
  (Join-Path $repoRoot 'desktop\src-tauri\target\docker-linux')
)
$outputDirectory = [System.IO.Path]::GetFullPath(
  (Join-Path $allowedOutputRoot $version)
)

$allowedPrefix = $allowedOutputRoot.TrimEnd(
  [System.IO.Path]::DirectorySeparatorChar,
  [System.IO.Path]::AltDirectorySeparatorChar
) + [System.IO.Path]::DirectorySeparatorChar

if (-not $outputDirectory.StartsWith(
    $allowedPrefix,
    [System.StringComparison]::OrdinalIgnoreCase
  )) {
  throw "Refusing to use an output directory outside $allowedOutputRoot"
}

if (Test-Path -LiteralPath $outputDirectory) {
  Remove-Item -LiteralPath $outputDirectory -Recurse -Force
}
New-Item -ItemType Directory -Path $outputDirectory -Force | Out-Null

Write-Host "Building EggClip $version for $Platform in Ubuntu 22.04..."

& docker buildx build `
  --platform $Platform `
  --file $dockerfilePath `
  --target artifacts `
  --output "type=local,dest=$outputDirectory" `
  $repoRoot

if ($LASTEXITCODE -ne 0) {
  throw "Docker Linux build failed with exit code $LASTEXITCODE."
}

$packages = @(
  Get-ChildItem -LiteralPath $outputDirectory -File |
    Where-Object { $_.Extension -eq '.deb' -or $_.Extension -eq '.AppImage' }
)

if ($packages.Count -ne 2) {
  throw "Expected one .deb and one .AppImage, found $($packages.Count)."
}

$checksumLines = $packages |
  Sort-Object Name |
  ForEach-Object {
    $hash = Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256
    "$($hash.Hash.ToLowerInvariant())  $($_.Name)"
  }
$checksumPath = Join-Path $outputDirectory 'SHA256SUMS.txt'
[System.IO.File]::WriteAllText(
  $checksumPath,
  (($checksumLines -join "`n") + "`n"),
  [System.Text.UTF8Encoding]::new($false)
)

Write-Host "Linux packages:"
$packages |
  Sort-Object Name |
  Select-Object Name, Length, FullName |
  Format-Table -AutoSize
Write-Host "Checksums: $checksumPath"
