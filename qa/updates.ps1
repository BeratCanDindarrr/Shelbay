$ErrorActionPreference = 'Stop'
$source = Join-Path $PSScriptRoot '../native/src/updates.ps1'
$temp = Join-Path ([IO.Path]::GetTempPath()) ("shelbay-" + [guid]::NewGuid())
[void][IO.Directory]::CreateDirectory($temp)
Push-Location $temp
try {
    $env:SB_PID = "$PID"
    $env:SB_MODE = 'package'
    $env:SB_VERSION = '0.2.0'
    $env:SB_TAG = 'v0.3.0'
    . $source
    $env:SB_MODE = 'stable'
    $assets = @(@{name=$asset},@{name="$asset.sig"})
    $releases = @(
        @{tag_name='v0.2.0';assets=$assets},
        @{tag_name='v0.10.0-beta.1';assets=$assets;prerelease=$true},
        @{tag_name='v0.3.0';assets=$assets},
        @{tag_name='v0.4.0';assets=@()},
        @{tag_name='v0.5.0';draft=$true;assets=$assets}
    )
    if ((Find-Release $releases) -ne 'v0.3.0') { throw 'Stable selection' }
    $env:SB_MODE = 'beta'
    if ((Find-Release $releases) -ne 'v0.10.0-beta.1') { throw 'Beta selection' }
    if ((Get-ReleaseVersion 'v0.3.0') -le (Get-ReleaseVersion 'v0.3.0-beta.9')) { throw 'Order' }
    if (Get-ReleaseVersion 'v1.0.0/../') { throw 'Invalid tag' }

    [void][IO.Directory]::CreateDirectory($stage)
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::Open($package, 'Create')
    foreach ($file in $files + 'version.txt') {
        $writer = [IO.StreamWriter]::new($zip.CreateEntry($file).Open())
        $writer.Write($env:SB_TAG)
        $writer.Dispose()
    }
    $zip.Dispose()
    $key = [Security.Cryptography.RSACryptoServiceProvider]::new(2048)
    $key.PersistKeyInCsp = $false
    $env:SB_KEY = $key.ToXmlString($false)
    $sig = $key.SignData([IO.File]::ReadAllBytes($package),'SHA256')
    [IO.File]::WriteAllBytes("$package.sig",$sig)
    $env:SB_MODE = 'install'
    Expand-VerifiedPackage
    [IO.File]::WriteAllText((Join-Path $root 'Shelbay.exe'), 'original')
    [IO.File]::WriteAllText((Join-Path $local 'profiles.json'), 'keep')
    [IO.File]::Delete((Join-Path $stage $files[2]))
    try { Install-Release; throw 'Expected rollback' } catch {
        if ($_.Exception.Message -eq 'Expected rollback') { throw }
    }
    if ((Get-Content Shelbay.exe) -ne 'original' -or (Test-Path $files[1])) { throw 'Rollback' }
    foreach ($file in $files) {
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName((Join-Path $root $file)))
        [IO.File]::WriteAllText((Join-Path $stage $file), 'updated')
    }
    function Start-Process($FilePath,$WorkingDirectory) {
        if ((Get-Content $FilePath) -ne 'updated') { throw 'Restart' }
    }
    Install-Release
    if ((Get-Content .local/profiles.json) -ne 'keep') { throw 'Lost profile' }
    [IO.File]::AppendAllText($package,'invalid')
    try { Expand-VerifiedPackage; throw 'Tampering accepted' } catch {
        if ($_.Exception.Message -ne 'Invalid signature') { throw }
    }
    'Release selection, signature, rollback, install, profile and tampering checks passed'
} finally {
    Pop-Location
    if ((Resolve-Path -LiteralPath $temp).Path -eq $temp -and (Split-Path $temp -Leaf) -match '^shelbay-[0-9a-f-]{36}$') {
        [IO.Directory]::Delete($temp,$true)
    }
}
