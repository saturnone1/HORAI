param(
    [string]$ProjectPath = ".\ASAP.csproj",
    [string]$AssetsPath = ".\artifacts\integration\ASAP\obj\project.assets.json",
    [string]$DockerIgnorePath = ".\Dockerfile.dockerignore",
    [string]$PackagesPath = ".\packages",
    [string]$RtiPackagesPath = ".\rti\nupkg",
    [switch]$SkipRestore
)

$ErrorActionPreference = "Stop"

if (-not $SkipRestore) {
    Write-Host "[Validate] Restoring assets graph..." -ForegroundColor Cyan
    $props = Join-Path $PSScriptRoot 'eng/Integration.Build.props'
    dotnet restore $ProjectPath "-p:DirectoryBuildPropsPath=$props" --configfile (Join-Path $PSScriptRoot 'nuget.config') | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "dotnet restore failed" }
}

if (-not (Test-Path $AssetsPath)) {
    throw "Assets file not found: $AssetsPath"
}

if (-not (Test-Path $DockerIgnorePath)) {
    throw ".dockerignore not found: $DockerIgnorePath"
}

if (-not (Test-Path $PackagesPath)) {
    throw "packages directory not found: $PackagesPath"
}

$assets = Get-Content $AssetsPath -Raw | ConvertFrom-Json
$requiredPackages = @(
    $assets.libraries.PSObject.Properties |
        Where-Object { $_.Value.type -eq 'package' } |
        ForEach-Object { $_.Name } |
        ForEach-Object {
            $name, $version = $_ -split '/'
            '{0}.{1}.nupkg' -f $name.ToLowerInvariant(), $version.ToLowerInvariant()
        } |
        Sort-Object -Unique
)

# Commercial RTI packages are not vendored in packages/: they come from the local RTI
# installation through rti/nupkg, which the Docker context allows with one wildcard.
$requiredRtiPackages = @($requiredPackages | Where-Object { $_ -like 'rti.*' })
$requiredPackages = @($requiredPackages | Where-Object { $_ -notlike 'rti.*' })

if ('!Signal-Forge/legacy/rti/nupkg/*.nupkg' -notin @(Get-Content $DockerIgnorePath | ForEach-Object { $_.Trim() })) {
    throw "$DockerIgnorePath must allow rti/nupkg/*.nupkg"
}

$allowlistedPackages = @(
    Get-Content $DockerIgnorePath |
        Where-Object { $_ -like '!Signal-Forge/legacy/packages/*.nupkg' } |
        ForEach-Object { ($_ -replace '^!Signal-Forge/legacy/packages/', '').Trim().ToLowerInvariant() } |
        Sort-Object -Unique
)

$missingFromAllowlist = @($requiredPackages | Where-Object { $_ -notin $allowlistedPackages })
$extraInAllowlist = @($allowlistedPackages | Where-Object { $_ -notin $requiredPackages })
$missingPackageFiles = @($requiredPackages | Where-Object { -not (Test-Path (Join-Path $PackagesPath $_)) })
# Compare names case-insensitively: the RTI installation ships "Rti.ConnextDds.*.nupkg".
$rtiFiles = @(Get-ChildItem $RtiPackagesPath -Filter *.nupkg -ErrorAction SilentlyContinue | ForEach-Object { $_.Name })
$missingRtiFiles = @($requiredRtiPackages | Where-Object { $_ -notin $rtiFiles })

if ($missingFromAllowlist.Count -eq 0 -and $extraInAllowlist.Count -eq 0 -and $missingPackageFiles.Count -eq 0 -and $missingRtiFiles.Count -eq 0) {
    $packageBytes = ($requiredPackages | ForEach-Object {
        (Get-Item (Join-Path $PackagesPath $_)).Length
    } | Measure-Object -Sum).Sum

    Write-Host "[Validate] Docker package allowlist is in sync." -ForegroundColor Green
    Write-Host ("[Validate] Required packages: {0} files / {1:N2} MB" -f $requiredPackages.Count, ($packageBytes / 1MB)) -ForegroundColor Gray
    exit 0
}

Write-Host "[Validate] Docker package allowlist mismatch detected." -ForegroundColor Red

if ($missingFromAllowlist.Count -gt 0) {
    Write-Host "Missing from .dockerignore allowlist:" -ForegroundColor Yellow
    $missingFromAllowlist | ForEach-Object { Write-Host ("  !packages/{0}" -f $_) }
}

if ($extraInAllowlist.Count -gt 0) {
    Write-Host "No longer needed in .dockerignore allowlist:" -ForegroundColor Yellow
    $extraInAllowlist | ForEach-Object { Write-Host ("  !packages/{0}" -f $_) }
}

if ($missingPackageFiles.Count -gt 0) {
    Write-Host "Missing package files in packages/:" -ForegroundColor Yellow
    $missingPackageFiles | ForEach-Object { Write-Host ("  {0}" -f $_) }
}

if ($missingRtiFiles.Count -gt 0) {
    Write-Host "Missing RTI packages in rti/nupkg/ (see PLACE_NUPKG_HERE.txt):" -ForegroundColor Yellow
    $missingRtiFiles | ForEach-Object { Write-Host ("  {0}" -f $_) }
}

exit 1
