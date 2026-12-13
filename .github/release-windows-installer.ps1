param(
    [Parameter(Mandatory = $true)][ValidateSet('build', 'smoke')][string]$Phase,
    [Parameter(Mandatory = $true)][string]$Work,
    [Parameter(Mandatory = $true)][string]$Archives
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'The Windows package smoke requires a fresh GitHub-hosted Windows runner'
}

$archivesFound = @(Get-ChildItem -LiteralPath $Archives -Filter '*.zip')
if ($archivesFound.Count -ne 1 -or
    $archivesFound[0].Name -notmatch '^voidview-(.+)-x86_64-pc-windows-msvc\.zip$') {
    throw 'Expected one Windows release archive with a valid name'
}
$archive = $archivesFound[0]
$version = $Matches[1]
$setupName = "voidview-$version-windows-x64-setup.exe"
$setup = Join-Path $Archives $setupName
$extract = Join-Path $Work "Installer bundle $Phase"
Expand-Archive -LiteralPath $archive.FullName -DestinationPath $extract
$bundle = Join-Path $extract $archive.BaseName
if (!(Test-Path -LiteralPath (Join-Path $bundle 'voidview.exe') -PathType Leaf)) {
    throw 'The Windows release archive does not contain its executable'
}

if ($Phase -eq 'build') {
    $iscc = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($iscc) {
        $compiler = $iscc.Source
    } else {
        $compiler = Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6/ISCC.exe'
    }
    if (!(Test-Path -LiteralPath $compiler -PathType Leaf)) {
        throw 'Inno Setup 6 compiler ISCC.exe was not found'
    }
    & $compiler "/DBundleDir=$bundle" "/DAppVersion=$version" "/O$Archives" `
        "/F$([IO.Path]::GetFileNameWithoutExtension($setupName))" "$PSScriptRoot/windows-setup.iss"
    if (!(Test-Path -LiteralPath $setup -PathType Leaf)) { throw 'Setup was not created' }
    return
}

if (!(Test-Path -LiteralPath $setup -PathType Leaf)) { throw 'The Windows setup executable is missing' }
$installDir = Join-Path $Work 'Setup test installation'
$profile = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'voidview'
$profileSentinel = Join-Path $profile 'setup-smoke-profile-sentinel.txt'
$unrelated = Join-Path $installDir 'unrelated-user-file.txt'
$startShortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Voidview.lnk'
$desktopShortcut = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) 'Voidview.lnk'
foreach ($path in @($installDir, $profileSentinel, $startShortcut, $desktopShortcut)) {
    if (Test-Path -LiteralPath $path) { throw "Installer smoke path is already in use: $path" }
}
New-Item -ItemType Directory -Force $profile, $installDir | Out-Null
Set-Content -LiteralPath $profileSentinel -Value 'preserve profile'
Set-Content -LiteralPath $unrelated -Value 'preserve unrelated file'

function Run-Setup([string[]]$ExtraArguments) {
    $arguments = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', "/DIR=`"$installDir`"")
    $process = Start-Process -FilePath $setup -ArgumentList ($arguments + $ExtraArguments) -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "Setup failed with exit code $($process.ExitCode)" }
}

function Assert-Shortcut([string]$Path) {
    if (!(Test-Path -LiteralPath $Path -PathType Leaf)) { throw "Missing shortcut: $Path" }
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($Path)
    if ($shortcut.TargetPath -ne (Join-Path $installDir 'voidview.exe')) {
        throw "Unexpected shortcut target: $($shortcut.TargetPath)"
    }
    $icon, $index = $shortcut.IconLocation -split ',', 2
    if ($icon -ne (Join-Path $installDir 'voidview.ico') -or !$index -or $index.Trim() -ne '0') {
        throw "Unexpected shortcut icon: $($shortcut.IconLocation)"
    }
}

try {
    Run-Setup @()
    Assert-Shortcut $startShortcut
    if (Test-Path -LiteralPath $desktopShortcut) { throw 'Desktop shortcut was created without opting in' }
    foreach ($file in Get-ChildItem -LiteralPath $bundle -File -Recurse -Force) {
        $relative = $file.FullName.Substring($bundle.Length).TrimStart('\')
        $installedFile = Join-Path $installDir $relative
        if (!(Test-Path -LiteralPath $installedFile -PathType Leaf) -or
            (Get-FileHash -LiteralPath $file.FullName).Hash -ne (Get-FileHash -LiteralPath $installedFile).Hash) {
            throw "Installed file differs from the release archive: $relative"
        }
    }
    Run-Setup @('/TASKS=desktopicon')
    Assert-Shortcut $startShortcut
    Assert-Shortcut $desktopShortcut
    Run-Setup @()
    Assert-Shortcut $desktopShortcut
    $uninstaller = Join-Path $installDir 'unins000.exe'
    if (!(Test-Path -LiteralPath $uninstaller -PathType Leaf)) { throw 'Uninstaller is missing' }
    $process = Start-Process -FilePath $uninstaller -ArgumentList @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART') -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "Uninstall failed with exit code $($process.ExitCode)" }
    if ((Test-Path -LiteralPath $startShortcut) -or (Test-Path -LiteralPath $desktopShortcut)) {
        throw 'Uninstall left a Voidview shortcut behind'
    }
    if ((Get-Content -LiteralPath $profileSentinel -Raw).Trim() -ne 'preserve profile' -or
        (Get-Content -LiteralPath $unrelated -Raw).Trim() -ne 'preserve unrelated file') {
        throw 'Uninstall changed the existing profile or unrelated file'
    }
} finally {
    Remove-Item -LiteralPath $profileSentinel -ErrorAction SilentlyContinue
}
