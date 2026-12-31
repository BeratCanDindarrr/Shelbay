$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$asset = 'Shelbay-Windows-x64.zip'
$root = (Get-Location).ProviderPath
$local = Join-Path $root '.local'
$stage = Join-Path $local "update-$env:SB_PID"
$package = Join-Path $stage $asset
$files = @('Shelbay.exe','newterminal-pty.exe','newterminal-worker.exe','LICENSE',
    '.local/check/Check.dll','.local/check/Check.deps.json','.local/check/Check.runtimeconfig.json',
    '.local/check/Microsoft.CodeAnalysis.dll','.local/check/Microsoft.CodeAnalysis.CSharp.dll')

function Get-ReleaseVersion($tag) {
    if ($tag -cmatch '^v(\d{1,5}\.\d{1,5}\.\d{1,5})(?:-beta\.(\d{1,5}))?\z') {
        $revision = if ($Matches[2]) { [int]$Matches[2] } else { 100000 }
        return [version]"$($Matches[1]).$revision"
    }
}

function Find-Release($releases) {
    $best = Get-ReleaseVersion "v$env:SB_VERSION"
    if (!$best) { throw 'Invalid local version' }
    $selected = ''
    foreach ($r in $releases) {
        $version = Get-ReleaseVersion $r.tag_name
        if ($r.draft -or !$version -or $version -le $best) { continue }
        if ($env:SB_MODE -eq 'stable' -and ($r.prerelease -or $version.Revision -lt 100000)) { continue }
        if ($r.assets.name -ccontains $asset -and $r.assets.name -ccontains "$asset.sig") {
            $best = $version
            $selected = $r.tag_name
        }
    }
    return $selected
}

function Expand-VerifiedPackage {
    $rsa = [Security.Cryptography.RSACryptoServiceProvider]::new()
    $rsa.FromXmlString($env:SB_KEY)
    $bytes = [IO.File]::ReadAllBytes($package)
    if (!$rsa.VerifyData($bytes, 'SHA256', [IO.File]::ReadAllBytes("$package.sig"))) {
        throw 'Invalid signature'
    }
    Add-Type -AssemblyName System.IO.Compression
    $zip = [IO.Compression.ZipArchive]::new([IO.MemoryStream]::new($bytes))
    try {
        $reader = [IO.StreamReader]::new($zip.GetEntry('version.txt').Open())
        try { $version = $reader.ReadToEnd().Trim() } finally { $reader.Dispose() }
        if ($version -cne $env:SB_TAG) { throw 'Wrong package version' }
        foreach ($file in $files) {
            $entry = $zip.GetEntry($file)
            if (!$entry -or !$entry.Length) { throw "Missing $file" }
            if ($env:SB_MODE -eq 'install') {
                $path = Join-Path $stage $file
                [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path))
                $stream = [IO.File]::Open($path, 'CreateNew')
                try { $entry.Open().CopyTo($stream) } finally { $stream.Dispose() }
            }
        }
    } finally { $zip.Dispose() }
}

function Install-Release {
    $backup = Join-Path $local ("backup-" + [guid]::NewGuid())
    $changed = @()
    try {
        foreach ($file in $files) {
            $target = Join-Path $root $file
            $source = Join-Path $stage $file
            $old = Join-Path $backup $file
            [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($old))
            if ([IO.File]::Exists($target)) {
                [IO.File]::Replace($source, $target, $old)
            } else {
                [IO.File]::Move($source, $target)
            }
            $changed += $file
        }
        Start-Process -FilePath (Join-Path $root 'Shelbay.exe') -WorkingDirectory $root
    } catch {
        [array]::Reverse($changed)
        foreach ($file in $changed) {
            $target = Join-Path $root $file
            $old = Join-Path $backup $file
            if ([IO.File]::Exists($old)) { [IO.File]::Copy($old, $target, $true) }
            else { [IO.File]::Delete($target) }
        }
        throw
    }
}

if ($env:SB_MODE -eq 'package') { return }
if ($env:SB_REPO -cnotmatch '^[A-Za-z0-9-]+/[A-Za-z0-9_.-]+\z') { throw 'Invalid repository' }
if ($env:SB_MODE -in 'stable','beta') {
    $url = "https://api.github.com/repos/$env:SB_REPO/releases?per_page=100"
    Find-Release (Invoke-RestMethod -Uri $url -UserAgent Shelbay -TimeoutSec 15)
    return
}
if (!(Get-ReleaseVersion $env:SB_TAG) -or (Get-ReleaseVersion $env:SB_TAG) -le (Get-ReleaseVersion "v$env:SB_VERSION")) {
    throw 'Invalid version'
}
if ($env:SB_MODE -eq 'download') {
    [void][IO.Directory]::CreateDirectory($stage)
    $url = "https://github.com/$env:SB_REPO/releases/download/$env:SB_TAG/$asset"
    foreach ($suffix in '.sig','') {
        Invoke-WebRequest -UseBasicParsing -Uri "$url$suffix" -OutFile "$package$suffix" -TimeoutSec 120
    }
    Expand-VerifiedPackage
    'verified'
    return
}
if ($env:SB_MODE -ne 'install') { throw 'Invalid operation' }
try {
    $parent = Get-Process -Id $env:SB_PID -ErrorAction SilentlyContinue
    if ($parent -and !$parent.WaitForExit(60000)) { throw 'Shelbay is still running' }
    $lock = [IO.File]::Open((Join-Path $local 'update.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
    try {
        Expand-VerifiedPackage
        Install-Release
    } finally { $lock.Dispose() }
} catch {
    $_ | Out-String | Set-Content -LiteralPath (Join-Path $local 'update-error.log')
    Add-Type -AssemblyName System.Windows.Forms
    [void][Windows.Forms.MessageBox]::Show('Kurulum tamamlanamadi. Ayrintilar icin .local/update-error.log dosyasina bakin.', 'Shelbay')
    exit 1
}
