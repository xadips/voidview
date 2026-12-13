param(
    [Parameter(Mandatory = $true)][ValidateSet('build', 'tools', 'smoke')][string]$Phase
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'The Windows package smoke requires a fresh GitHub-hosted Windows runner'
}

# Winit owns a zero-size window with WS_VISIBLE. Find the titled app window
# explicitly because closing Winit's helper can break its event loop.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class ReleaseWindow {
    private delegate bool WindowCallback(IntPtr window, IntPtr context);

    [DllImport("user32.dll")]
    private static extern bool EnumWindows(WindowCallback callback, IntPtr context);
    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")]
    private static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern int GetWindowText(IntPtr window, StringBuilder text, int size);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool PostMessageW(IntPtr window, uint message, IntPtr wparam, IntPtr lparam);

    public static IntPtr Find(uint process) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((window, context) => {
            GetWindowThreadProcessId(window, out uint owner);
            if (owner == process && IsWindowVisible(window)) {
                var title = new StringBuilder(128);
                GetWindowText(window, title, title.Capacity);
                if (title.ToString() == "Voidview") {
                    found = window;
                    return false;
                }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static void Close(IntPtr window) {
        const uint WM_CLOSE = 0x0010;
        if (!PostMessageW(window, WM_CLOSE, IntPtr.Zero, IntPtr.Zero)) {
            throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
        }
    }
}
'@

$target = 'x86_64-pc-windows-msvc'
$work = Join-Path $env:RUNNER_TEMP 'voidview-release'
if ($env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = [System.IO.Path]::GetFullPath($env:CARGO_TARGET_DIR, $PWD.Path)
} else {
    $env:CARGO_TARGET_DIR = Join-Path $work 'rust-target'
}
$bin = Join-Path $env:CARGO_TARGET_DIR "$target/release"
$archives = Join-Path $work 'archives'
$builtTool = Join-Path $env:CARGO_TARGET_DIR "$target/debug/xtask.exe"
$tools = Join-Path $work 'tools'
if ($Phase -eq 'build') {
    $releaseTool = $builtTool
    cargo test --locked -p xtask --target $target --bin xtask desktop_paths_and_modes_match_each_platform
    cargo build --locked -p xtask --target $target
    & $releaseTool package build --target $target --target-dir $env:CARGO_TARGET_DIR

    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
    $dumpbin = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
        -find 'VC\Tools\MSVC\**\bin\Hostx64\x64\dumpbin.exe' | Select-Object -First 1
    if (!$dumpbin) { throw 'MSVC dumpbin was not found' }
    & $dumpbin /DEPENDENTS /IMPORTS (Join-Path $bin 'voidview.exe')
    & $releaseTool package archive --target $target --bin-dir $bin `
        --forbid-path $env:CARGO_TARGET_DIR --output-dir $archives
    & "$PSScriptRoot/release-windows-installer.ps1" -Phase build -Work $work -Archives $archives
    return
}

if ($Phase -eq 'tools') {
    New-Item -ItemType Directory -Force $tools | Out-Null
    cargo build --locked -p xtask --target $target
    $harness = & $builtTool package build-smoke --target $target --target-dir $env:CARGO_TARGET_DIR
    if (!$harness -or @($harness).Count -ne 1 -or !(Test-Path -LiteralPath $harness -PathType Leaf)) {
        throw 'Expected one release model test executable'
    }
    $events = cargo test --locked --target $target -p xtask --test windows_update_smoke `
        --no-run --message-format=json-render-diagnostics
    $updateHarnesses = @($events | ForEach-Object {
        $event = $_ | ConvertFrom-Json
        if ($event.reason -eq 'compiler-artifact' -and
            $event.target.name -eq 'windows_update_smoke' -and $event.executable) {
            $event.executable
        }
    })
    if ($updateHarnesses.Count -ne 1 -or
        !(Test-Path -LiteralPath $updateHarnesses[0] -PathType Leaf)) {
        throw 'Expected one Windows update test executable'
    }
    Copy-Item -LiteralPath $updateHarnesses[0] -Destination (Join-Path $tools 'windows-update-smoke.exe')
    Copy-Item -LiteralPath $builtTool -Destination (Join-Path $tools 'xtask.exe')
    Copy-Item -LiteralPath $harness -Destination (Join-Path $tools 'release-model-smoke.exe')
    return
}

$releaseTool = Join-Path $tools 'xtask.exe'
$harness = Join-Path $tools 'release-model-smoke.exe'
$updateHarness = Join-Path $tools 'windows-update-smoke.exe'
foreach ($path in @($releaseTool, $harness, $updateHarness)) {
    if (!(Test-Path -LiteralPath $path -PathType Leaf)) {
        throw "Missing smoke tool: $path"
    }
}

$archive = @(Get-ChildItem -LiteralPath $archives -Filter '*.zip')
if ($archive.Count -ne 1) { throw 'Expected one release archive' }
$extracted = Join-Path $work 'Extracted Voidview release'
$bundleName = $archive[0].BaseName
$extractedRoot = Join-Path $extracted $bundleName
$local = [Environment]::GetFolderPath('LocalApplicationData')
$roaming = [Environment]::GetFolderPath('ApplicationData')
$installRoot = Join-Path $local 'Programs/Voidview'
$installed = Join-Path $installRoot $bundleName
$executable = Join-Path $installed 'voidview.exe'
$profileRoots = @((Join-Path $local 'voidview'), (Join-Path $roaming 'voidview')) | Select-Object -Unique
if (Test-Path -LiteralPath $installRoot) { throw 'The smoke install path is already in use' }
foreach ($profileRoot in $profileRoots) {
    if (Test-Path -LiteralPath $profileRoot) { throw 'The smoke profile path is already in use' }
}
$cwd = Join-Path $work 'Unrelated working directory'
New-Item -ItemType Directory $cwd | Out-Null
$rules = 'Voidview release smoke ' + [guid]::NewGuid().ToString()

try {
    foreach ($name in @('voidview.exe', 'release-model-smoke.exe')) {
        New-NetFirewallRule -DisplayName "$rules $name" -Group $rules -Enabled True -Profile Any `
            -Direction Outbound -Action Block -Program (Join-Path $extractedRoot $name) | Out-Null
    }
    & $releaseTool package smoke --archive $archive[0].FullName --harness $harness --extract-dir $extracted
    New-Item -ItemType Directory $installRoot | Out-Null
    New-NetFirewallRule -DisplayName "$rules installed desktop" -Group $rules -Enabled True -Profile Any `
        -Direction Outbound -Action Block -Program $executable | Out-Null
    Move-Item -LiteralPath $extractedRoot -Destination $installed
    Remove-Item -LiteralPath $extracted
    $logDirectory = Join-Path $local 'voidview/logs'

    Remove-Item Env:VOIDVIEW_MODELS_DIR -ErrorAction SilentlyContinue
    Remove-Item Env:VOIDVIEW_HOME -ErrorAction SilentlyContinue
    # A hosted VM can exercise the default wgpu path with a software adapter.
    $env:SLINT_WGPU_CPU = '1'
    foreach ($renderer in @('femtovg-wgpu', 'software')) {
        $options = @('--page', 'collection')
        if ($renderer -eq 'software') {
            # Reinstall from the same tested ZIP into a clean program directory, keeping the profile.
            Remove-Item -LiteralPath $installed -Recurse
            Expand-Archive -LiteralPath $archive[0].FullName -DestinationPath $installRoot
            # Exercise the OCR files exactly as the native Windows extractor installed them.
            $installedHarness = Join-Path $installed 'release-model-smoke.exe'
            New-NetFirewallRule -DisplayName "$rules installed OCR" -Group $rules -Enabled True -Profile Any `
                -Direction Outbound -Action Block -Program $installedHarness | Out-Null
            Copy-Item -LiteralPath $harness -Destination $installedHarness
            Push-Location $cwd
            try {
                $env:VOIDVIEW_HOME = Join-Path $work 'Native extraction OCR profile'
                $env:VOIDVIEW_RELEASE_MODEL_SMOKE = 'valid'
                & $installedHarness --ignored --exact packaged_reward_model --nocapture
            } finally {
                Pop-Location
                Remove-Item Env:VOIDVIEW_HOME, Env:VOIDVIEW_RELEASE_MODEL_SMOKE
                Remove-Item -LiteralPath $installedHarness
            }
            $options += @('--renderer', 'software')
        }
        $app = Start-Process -FilePath $executable -ArgumentList $options -WorkingDirectory $cwd `
            -NoNewWindow -PassThru
        try {
            $deadline = (Get-Date).AddSeconds(25)
            do {
                Start-Sleep -Milliseconds 100
                $app.Refresh()
                $window = [ReleaseWindow]::Find($app.Id)
            } until ($app.HasExited -or $window -ne [IntPtr]::Zero -or (Get-Date) -ge $deadline)
            if ($app.HasExited) { throw "$renderer exited during launch with code $($app.ExitCode)" }
            if ($window -eq [IntPtr]::Zero) { throw "$renderer did not open a visible Voidview window" }
            $log = Join-Path $logDirectory '*.log'
            if (!(Select-String -Path $log -Pattern "renderer selected.*renderer=$renderer\b" -Quiet)) {
                Get-Content -Path $log
                throw "$renderer was not selected"
            }
            Write-Output "Graphics and CRT modules loaded by $renderer"
            $app.Modules | Where-Object { $_.ModuleName -match '^(d3d|dx|vulkan|opengl|vcruntime|msvcp|ucrtbase)' } |
                Select-Object ModuleName, FileName | Format-Table -AutoSize
            [ReleaseWindow]::Close($window)
            if (!$app.WaitForExit(45000)) {
                Get-Content -Path $log
                $visible = [ReleaseWindow]::Find($app.Id) -ne [IntPtr]::Zero
                throw "$renderer did not exit after the close request. Voidview window visible: $visible"
            }
            if ($app.ExitCode -ne 0) { throw "$renderer exited with code $($app.ExitCode)" }
            & $releaseTool package smoke-log --archive $archive[0].FullName --log-dir $logDirectory
        } finally {
            if (!$app.HasExited) { Stop-Process -Id $app.Id -Force }
        }
    }
    Remove-Item -LiteralPath $installed -Recurse
    if (Test-Path -LiteralPath $executable) { throw 'The portable executable was not removed' }
    foreach ($profileRoot in $profileRoots) {
        if (!(Test-Path -LiteralPath $profileRoot -PathType Container)) {
            throw 'The default Windows profile directory was not preserved'
        }
    }
    if (!(Get-ChildItem -LiteralPath $logDirectory -Filter '*.log')) { throw 'No preserved startup log' }
} finally {
    Get-NetFirewallRule -Group $rules -ErrorAction SilentlyContinue | Remove-NetFirewallRule
}

& "$PSScriptRoot/release-windows-update.ps1" -Archive $archive[0].FullName -Work $work `
    -ModelHarness $harness -UpdateHarness $updateHarness -Target $target

& "$PSScriptRoot/release-windows-installer.ps1" -Phase smoke -Work $work -Archives $archives
