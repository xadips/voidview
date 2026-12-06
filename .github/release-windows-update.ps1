param(
    [Parameter(Mandatory)][string]$Archive,
    [Parameter(Mandatory)][string]$Work,
    [Parameter(Mandatory)][string]$ModelHarness,
    [Parameter(Mandatory)][string]$UpdateHarness,
    [Parameter(Mandatory)][string]$Target
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'The Windows updater smoke requires a fresh GitHub-hosted Windows runner'
}

$metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
$version = ($metadata.packages | Where-Object name -eq 'ui').version
$bundle = (Get-Item -LiteralPath $Archive).BaseName
$stage = Join-Path $Work 'Update source staging'
$source = Join-Path $stage $bundle
$feed = Join-Path $Work 'Local update feed'
$localData = Join-Path $Work 'Managed LocalAppData'
$install = Join-Path $localData 'Programs/Voidview/app'
$exe = Join-Path $install 'voidview.exe'
$notice = Join-Path $install 'NOTICE'
$previous = Join-Path (Split-Path -Parent $install) 'app.previous'
$previousNotice = Join-Path $previous 'NOTICE'
$retiredFile = 'share/voidview/smoke-predecessor.txt'
$profile = Join-Path $Work 'Managed Voidview profile'
$rules = 'Voidview update smoke ' + [guid]::NewGuid().ToString()

if (!(Test-Path -LiteralPath $UpdateHarness -PathType Leaf)) {
    throw 'Expected a Windows updater test executable'
}
& $UpdateHarness --nocapture

Expand-Archive -LiteralPath $Archive -DestinationPath $stage
if (!(Test-Path -LiteralPath (Join-Path $source '.voidview-managed') -PathType Leaf)) {
    throw 'The packaged Windows bundle is missing the managed install marker'
}
# In a rehearsal, rename only the archive root to exercise the stable version naming contract.
$stableBundle = "voidview-$version-$Target"
if ($bundle -ne $stableBundle) {
    Rename-Item -LiteralPath $source -NewName $stableBundle
    $source = Join-Path $stage $stableBundle
}
New-Item -ItemType Directory $feed, (Split-Path -Parent $install), $profile | Out-Null
$assetName = "$stableBundle.zip"
$asset = Join-Path $feed $assetName
if ($bundle -eq $stableBundle) {
    Copy-Item -LiteralPath $Archive -Destination $asset
} else {
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $source, $asset, [System.IO.Compression.CompressionLevel]::Optimal, $true)
}
@{
    version = $version
    filename = $assetName
    sha256 = (Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash.ToLowerInvariant()
    size = (Get-Item -LiteralPath $asset).Length
} | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $feed 'windows-update.json') -Encoding utf8NoBOM

Copy-Item -LiteralPath $source -Destination $install -Recurse
Add-Content -LiteralPath $notice -Value 'Native update smoke predecessor'
$previousNoticeHash = (Get-FileHash -LiteralPath $notice -Algorithm SHA256).Hash
Set-Content -LiteralPath (Join-Path $install $retiredFile) -Value 'obsolete managed resource'
$inventoryPath = Join-Path $install '.voidview-files.json'
$inventory = Get-Content -Raw -LiteralPath $inventoryPath | ConvertFrom-Json
$inventory.files = @($inventory.files + $retiredFile | Sort-Object)
$inventory | ConvertTo-Json | Set-Content -LiteralPath $inventoryPath -Encoding utf8NoBOM
Copy-Item -LiteralPath $UpdateHarness -Destination $exe -Force
$sentinel = Join-Path $profile 'existing-profile.txt'
Set-Content -LiteralPath $sentinel -Value 'keep this profile'
$env:VOIDVIEW_HOME = $profile
$env:VOIDVIEW_TEST_WINDOWS_UPDATE_INSTALL = $exe
$env:VOIDVIEW_TEST_WINDOWS_UPDATE_FEED = $feed
try {
    $installedModel = Join-Path $install 'release-model-smoke.exe'
    New-NetFirewallRule -DisplayName "$rules OCR" -Group $rules -Enabled True -Profile Any `
        -Direction Outbound -Action Block -Program $installedModel | Out-Null
    & $exe --ignored --exact install_full_update --nocapture
    $deadline = (Get-Date).AddSeconds(60)
    do {
        Start-Sleep -Milliseconds 200
        $restarted = Get-Process -Name voidview -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -eq $exe } | Select-Object -First 1
    } until ($restarted -or (Get-Date) -ge $deadline)
    if (!$restarted) { throw 'The managed app did not restart' }
    try {
        $expectedHash = (Get-FileHash -LiteralPath (Join-Path $source 'voidview.exe') -Algorithm SHA256).Hash
        $installedHash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
        $expectedNotice = (Get-FileHash -LiteralPath (Join-Path $source 'NOTICE') -Algorithm SHA256).Hash
        $installedNotice = (Get-FileHash -LiteralPath $notice -Algorithm SHA256).Hash
        if ($installedHash -ne $expectedHash -or $installedNotice -ne $expectedNotice -or `
            (Test-Path -LiteralPath (Join-Path $install $retiredFile))) {
            throw 'The restarted process did not use the replacement bundle'
        }
        if ((Get-FileHash -LiteralPath $previousNotice -Algorithm SHA256).Hash -ne $previousNoticeHash -or `
            !(Test-Path -LiteralPath (Join-Path $previous $retiredFile) -PathType Leaf)) {
            throw 'The previous bundle was not preserved for recovery'
        }
        if ((Get-Content -LiteralPath $sentinel) -ne 'keep this profile') { throw 'The update changed the profile' }

        Copy-Item -LiteralPath $ModelHarness -Destination $installedModel
        $env:VOIDVIEW_HOME = Join-Path $Work 'Managed update OCR profile'
        $env:VOIDVIEW_RELEASE_MODEL_SMOKE = 'valid'
        & $installedModel --ignored --exact packaged_reward_model --nocapture
    } finally {
        if (!$restarted.HasExited) { Stop-Process -Id $restarted.Id -Force }
    }
} finally {
    Remove-Item Env:VOIDVIEW_HOME, Env:VOIDVIEW_TEST_WINDOWS_UPDATE_INSTALL, Env:VOIDVIEW_TEST_WINDOWS_UPDATE_FEED, `
        Env:VOIDVIEW_RELEASE_MODEL_SMOKE -ErrorAction SilentlyContinue
    Get-NetFirewallRule -Group $rules -ErrorAction SilentlyContinue | Remove-NetFirewallRule
}
