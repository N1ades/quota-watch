# Run from the repository root after a locked Windows x64 release build.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem

$metadata = cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
if ($LASTEXITCODE) { throw 'Cannot read Cargo metadata.' }
$version = ($metadata.packages | Where-Object id -EQ $metadata.resolve.root).version
if (!$version) { throw 'Missing package version.' }

$exe = Join-Path $metadata.target_directory 'release/quota-watch.exe'
if (!(Test-Path -LiteralPath $exe)) { throw "Missing release executable: $exe" }

$bytes = [IO.File]::ReadAllBytes($exe)
$pe = [BitConverter]::ToInt32($bytes, 60)
$strings = [Text.Encoding]::ASCII.GetString($bytes)
if ([BitConverter]::ToUInt16($bytes, $pe + 4) -ne 0x8664 -or
    !$strings.Contains('Quota Watch') -or
    $strings.Contains($env:USERPROFILE)) {
    throw 'Expected a Windows x64 production build with remapped paths.'
}

$identity = Start-Process -FilePath $exe -ArgumentList '--update-identity', 'quota-watch', 'public', $version -Wait -PassThru -WindowStyle Hidden
if ($identity.ExitCode -ne 0) {
    throw "Executable update identity check failed for v$version (exit $($identity.ExitCode))."
}

$root = Join-Path $metadata.target_directory "package-$([guid]::NewGuid())"
$licenses = Join-Path $root 'licenses'
New-Item -ItemType Directory -Path $licenses | Out-Null

Copy-Item -LiteralPath $exe -Destination (Join-Path $root 'Quota Watch.exe')
Copy-Item -LiteralPath 'LICENSE' -Destination (Join-Path $root 'LICENSE')
$readme = Get-Content -Raw -LiteralPath 'docs/windows-readme.txt'
$readme.Replace('@VERSION@', $version) | Set-Content -LiteralPath (Join-Path $root 'README.txt') -NoNewline -Encoding utf8
Copy-Item -LiteralPath 'assets/LICENSE-DejaVu.txt' -Destination (Join-Path $licenses 'BeyondSymbols-LICENSE-DejaVu.txt')

$inventory = foreach ($pkg in ($metadata.packages | Sort-Object name, version)) {
    if ($pkg.id -eq $metadata.resolve.root) { continue }
    $dir = Split-Path $pkg.manifest_path
    $notices = @(Get-ChildItem -LiteralPath $dir -File | Where-Object Name -Match '^(license|licence|notice|copyright|unlicense|copying)')
    if ($notices.Count) {
        $dest = New-Item -ItemType Directory -Path (Join-Path $licenses "$($pkg.name)-$($pkg.version)")
        foreach ($notice in $notices) {
            Copy-Item -LiteralPath $notice.FullName -Destination $dest.FullName
        }
    }
    [pscustomobject]@{
        package = $pkg.name
        version = $pkg.version
        license = $pkg.license
        link = "https://crates.io/crates/$($pkg.name)/$($pkg.version)"
        notice_count = $notices.Count
    }
}
$inventory | Export-Csv -LiteralPath (Join-Path $licenses 'inventory.csv') -Encoding utf8 -NoTypeInformation

$entries = foreach ($file in (Get-ChildItem -LiteralPath $root -File -Recurse | Sort-Object FullName)) {
    $path = $file.FullName.Substring($root.Length + 1).Replace('\', '/')
    "$((Get-FileHash -LiteralPath $file.FullName).Hash.ToLowerInvariant())  $path"
}
[IO.File]::WriteAllLines((Join-Path $root 'SHA256SUMS.txt'), [string[]]$entries)

$zip = "$root.zip"
$writer = [IO.Compression.ZipFile]::Open($zip, 'Create')
try {
    foreach ($file in (Get-ChildItem -LiteralPath $root -File -Recurse)) {
        $path = $file.FullName.Substring($root.Length + 1).Replace('\', '/')
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($writer, $file.FullName, $path)
    }
} finally { $writer.Dispose() }

$archive = [IO.Compression.ZipFile]::OpenRead($zip)
try {
    if ($archive.Entries.Count -ne $entries.Count + 1) { throw 'Unexpected ZIP contents.' }
    foreach ($line in $entries) {
        $hash, $name = $line -split '  ', 2
        $stream = $archive.GetEntry($name).Open()
        try {
            if ((Get-FileHash -InputStream $stream).Hash -ne $hash) { throw "Checksum mismatch for $name" }
        } finally { $stream.Dispose() }
    }
} finally { $archive.Dispose() }

$distDir = Join-Path (Get-Location).ProviderPath 'dist'
New-Item -ItemType Directory -Force -Path $distDir | Out-Null
$exeDist = Join-Path $distDir 'Quota-Watch-Windows-x64.exe'
$zipDist = Join-Path $distDir 'Quota-Watch-Windows-x64.zip'
$sumsDist = Join-Path $distDir 'SHA256SUMS.txt'

Copy-Item -LiteralPath $exe -Destination $exeDist -Force
Copy-Item -LiteralPath $zip -Destination $zipDist -Force

$exeHash = (Get-FileHash -LiteralPath $exeDist).Hash.ToLowerInvariant()
$zipHash = (Get-FileHash -LiteralPath $zipDist).Hash.ToLowerInvariant()
$releaseSums = @(
    "$exeHash  Quota-Watch-Windows-x64.exe",
    "$zipHash  Quota-Watch-Windows-x64.zip"
)
[IO.File]::WriteAllLines($sumsDist, [string[]]$releaseSums)

Remove-Item -Recurse -Force -LiteralPath $root, $zip -ErrorAction SilentlyContinue

Write-Output "Packaged Quota Watch $version"
Write-Output "  $exeHash  dist/Quota-Watch-Windows-x64.exe"
Write-Output "  $zipHash  dist/Quota-Watch-Windows-x64.zip"

if ($env:GITHUB_ENV) {
    "QW_VERSION=$version" | Add-Content -LiteralPath $env:GITHUB_ENV -Encoding utf8
    "QW_EXE=dist/Quota-Watch-Windows-x64.exe" | Add-Content -LiteralPath $env:GITHUB_ENV -Encoding utf8
    "QW_ZIP=dist/Quota-Watch-Windows-x64.zip" | Add-Content -LiteralPath $env:GITHUB_ENV -Encoding utf8
    "QW_SUMS=dist/SHA256SUMS.txt" | Add-Content -LiteralPath $env:GITHUB_ENV -Encoding utf8
}
