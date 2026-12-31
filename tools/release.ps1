param(
    [switch]$NewKey,
    [switch]$TestPackage
)
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
$env:SB_MODE = 'package'
. .\native\src\updates.ps1
$versionLine = Get-Content native/Cargo.toml | Select-String '^version = "([^"]+)"' | Select-Object -First 1
$tag = 'v' + $versionLine.Matches[0].Groups[1].Value
if (!(Get-ReleaseVersion $tag)) { throw 'Expected vX.Y.Z or vX.Y.Z-beta.N' }

$keyPath = Join-Path $env:LOCALAPPDATA 'Shelbay\release-key.dpapi'
$rsa = [Security.Cryptography.RSACryptoServiceProvider]::new(3072)
$rsa.PersistKeyInCsp = $false
if ($TestPackage) {
    Write-Warning 'Local test only. This key will not be saved.'
} elseif ($NewKey) {
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($keyPath))
    $secret = ConvertTo-SecureString $rsa.ToXmlString($true) -AsPlainText -Force
    ConvertFrom-SecureString $secret | Out-File -LiteralPath $keyPath -NoClobber -Encoding ascii
} else {
    if (!(Test-Path -LiteralPath $keyPath)) { throw 'Signing key missing. Use -NewKey only for the first release.' }
    $secret = Get-Content -LiteralPath $keyPath | ConvertTo-SecureString
    $rsa.FromXmlString([Net.NetworkCredential]::new('', $secret).Password)
}
$env:SHELBAY_RELEASE_KEY = $rsa.ToXmlString($false)
.\build.cmd --package
if ($LASTEXITCODE) { throw 'Build failed' }

Add-Type -AssemblyName System.IO.Compression.FileSystem
$dist = if ($TestPackage) { Join-Path $local 'test-release' } else { Join-Path $local "releases\$tag" }
[void][IO.Directory]::CreateDirectory($dist)
$path = Join-Path $dist $asset
if ($TestPackage -and (Test-Path -LiteralPath $path)) { Remove-Item -LiteralPath $path }
$bin = 'native/target/debug'
$sources = @{
    'Shelbay.exe' = "$bin/newterminal-native.exe"
    'newterminal-pty.exe' = "$bin/newterminal-core.exe"
    'newterminal-worker.exe' = "$bin/newterminal-worker.exe"
}
$zip = [IO.Compression.ZipFile]::Open($path, 'Create')
try {
    foreach ($file in $files + @('start.cmd','terminal-theme.json')) {
        $src = if ($sources.ContainsKey($file)) { $sources[$file] } else { $file }
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, (Resolve-Path -LiteralPath $src).Path, $file)
    }
    $writer = [IO.StreamWriter]::new($zip.CreateEntry('version.txt').Open())
    try { $writer.Write($tag) } finally { $writer.Dispose() }
} finally { $zip.Dispose() }
[IO.File]::WriteAllBytes("$path.sig", $rsa.SignData([IO.File]::ReadAllBytes($path), 'SHA256'))
Write-Host "GitHub Release $tag - upload both files from $dist"
