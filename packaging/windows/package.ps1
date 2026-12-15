[CmdletBinding()]
param(
    [string]$Output,
    [string]$SingBoxArchive,
    [switch]$Installer = $true,
    [string]$IsccPath,
    [ValidatePattern('^[A-Fa-f0-9]{40}$')]
    [string]$SigningCertificateThumbprint
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).Path
if (-not $Output) {
    $Output = Join-Path $root 'dist'
}
if ($SingBoxArchive) {
    $SingBoxArchive = (Resolve-Path -LiteralPath $SingBoxArchive).Path
}

function Find-InnoCompiler {
    $command = Get-Command ISCC.exe -CommandType Application -ErrorAction SilentlyContinue
    if ($command) {
        return $command.Source
    }
    $locations = @(${env:ProgramFiles(x86)}, $env:ProgramFiles, (Join-Path $env:LOCALAPPDATA 'Programs'))
    foreach ($location in $locations) {
        if ($location) {
            foreach ($name in @('Inno Setup 7', 'Inno Setup 6')) {
                $candidate = Join-Path $location "$name/ISCC.exe"
                if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                    return $candidate
                }
            }
        }
    }
    throw 'ISCC.exe was not found. Install Inno Setup 6.6 or newer, or pass -IsccPath.'
}

function Find-WindowsSdkTool([string]$Name) {
    $command = Get-Command $Name -CommandType Application -ErrorAction SilentlyContinue
    if ($command) {
        return $command.Source
    }
    $sdk = $env:WindowsSdkDir
    if (-not $sdk) {
        $sdk = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits/10'
    }
    $sdkBin = Join-Path $sdk 'bin'
    $toolArchitecture = switch ($env:PROCESSOR_ARCHITECTURE) {
        'ARM64' { 'arm64' }
        'AMD64' { 'x64' }
        default { 'x86' }
    }
    $versions = Get-ChildItem -LiteralPath $sdkBin -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' } |
        Sort-Object { [version]$_.Name } -Descending |
        Select-Object -ExpandProperty FullName
    foreach ($directory in @($versions | Where-Object { $_ }) + $sdkBin) {
        $candidate = Join-Path $directory "$toolArchitecture/$Name"
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            return $candidate
        }
    }
    throw "$Name was not found. Install the Windows SDK or add its tools to PATH."
}

function Get-ExecutableArchitecture([string]$Executable) {
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($Executable))
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) {
            throw "Expected a Windows executable at $Executable"
        }
        $reader.BaseStream.Position = 0x3c
        $offset = $reader.ReadUInt32()
        $reader.BaseStream.Position = $offset
        if ($reader.ReadUInt32() -ne 0x4550) {
            throw "Invalid PE header in $Executable"
        }
        switch ($reader.ReadUInt16()) {
            0x8664 { return 'amd64' }
            0xaa64 { return 'arm64' }
            default { throw "Expected an amd64 or arm64 executable at $Executable" }
        }
    } finally {
        $reader.Dispose()
    }
}

function Publish-PackageFile([string]$Source, [string]$Destination) {
    if ([IO.File]::Exists($Destination)) {
        [IO.File]::Replace($Source, $Destination, [NullString]::Value)
    } else {
        [IO.File]::Move($Source, $Destination)
    }
}

if ($Installer) {
    $compiler = if ($IsccPath) { (Resolve-Path -LiteralPath $IsccPath).Path } else { Find-InnoCompiler }
    if ($SigningCertificateThumbprint) {
        $signTool = Find-WindowsSdkTool 'SignTool.exe'
        $certificate = Get-Item -LiteralPath "Cert:\CurrentUser\My\$SigningCertificateThumbprint"
        if (-not $certificate.HasPrivateKey) {
            throw 'The installer signing certificate has no accessible private key.'
        }
    }
}

$manifest = Join-Path $root 'Cargo.toml'
$metadata = cargo metadata --manifest-path $manifest --locked --no-deps --format-version 1
if ($LASTEXITCODE -ne 0) {
    throw 'Cargo metadata failed.'
}
$package = ($metadata | ConvertFrom-Json).packages | Where-Object { $_.name -eq 'viabox-app' }
$build = @{}
cargo build --manifest-path $manifest --release --locked -p viabox-app --features windows-gui --bin viabox --message-format=json-render-diagnostics | ForEach-Object {
    $message = ConvertFrom-Json -InputObject $_
    if ($message.reason -eq 'compiler-message') {
        [Console]::Error.Write($message.message.rendered)
    } elseif ($message.reason -eq 'compiler-artifact' -and $message.executable) {
        $build[$message.target.name] = $message.executable
    }
}
if ($LASTEXITCODE -ne 0 -or -not $build['viabox']) {
    throw 'Cargo did not build the ViaBox application.'
}

$architecture = Get-ExecutableArchitecture $build['viabox']
$packageName = "viabox-$($package.version)-windows-$architecture"
$releaseApi = 'https://api.github.com/repos/SagerNet/sing-box/releases'
$headers = @{
    Accept = 'application/vnd.github+json'
    'X-GitHub-Api-Version' = '2022-11-28'
}
if ($env:GH_TOKEN) {
    $headers.Authorization = "Bearer $env:GH_TOKEN"
}
$release = Invoke-RestMethod -UseBasicParsing -TimeoutSec 60 -Uri "$releaseApi/latest" -Headers $headers
$tag = $release.tag_name
if ($tag -cnotmatch '^v[0-9]+\.[0-9]+\.[0-9]+$') {
    throw "Unexpected latest sing-box release tag: $tag"
}
$version = $tag.Substring(1)
$engineFolder = "sing-box-$version-windows-$architecture"
$archiveName = "$engineFolder.zip"
$asset = $release.assets | Where-Object { $_.name -ceq $archiveName } | Select-Object -First 1
if (-not $asset -or -not $asset.browser_download_url) {
    throw "Latest sing-box release $tag does not contain $archiveName."
}
if ($asset.digest -notmatch '^sha256:([a-f0-9]{64})$') {
    throw "Latest sing-box release $tag has no SHA-256 digest for $archiveName."
}
$expectedHash = $Matches[1].ToLowerInvariant()

$outputPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
$outputPath = [IO.Directory]::CreateDirectory($outputPath).FullName
$stageName = '.viabox-package-' + [Guid]::NewGuid().ToString('N')
$stage = Join-Path $outputPath $stageName
[IO.Directory]::CreateDirectory($stage) | Out-Null
try {
    if (-not $SingBoxArchive) {
        $SingBoxArchive = Join-Path $stage $archiveName
        $downloadUrl = $asset.browser_download_url
        $downloadHeaders = @{}
        if ($env:GH_TOKEN) {
            $downloadUrl = "$releaseApi/assets/$($asset.id)"
            $downloadHeaders = $headers.Clone()
            $downloadHeaders.Accept = 'application/octet-stream'
        }
        Write-Host "Downloading $downloadUrl"
        Invoke-WebRequest -UseBasicParsing -TimeoutSec 180 -Uri $downloadUrl -Headers $downloadHeaders -OutFile $SingBoxArchive
    }
    if ((Get-FileHash -LiteralPath $SingBoxArchive -Algorithm SHA256).Hash -ne $expectedHash) {
        throw "$SingBoxArchive does not match $archiveName. Expected SHA-256 $expectedHash."
    }

    $bundle = Join-Path $stage $packageName
    $licenses = Join-Path $bundle 'licenses'
    [IO.Directory]::CreateDirectory($licenses) | Out-Null
    Copy-Item -LiteralPath $build['viabox'] -Destination (Join-Path $bundle 'viabox.exe')
    Copy-Item -LiteralPath (Join-Path $root 'LICENSE') -Destination (Join-Path $licenses 'GPL-3.0.txt')
    & (Join-Path $PSScriptRoot 'rule-sets.ps1') -Bundle $bundle

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [IO.Compression.ZipFile]::OpenRead($SingBoxArchive)
    try {
        $members = @{
            'sing-box.exe' = (Join-Path $bundle 'sing-box.exe')
            'libcronet.dll' = (Join-Path $bundle 'libcronet.dll')
            'LICENSE' = (Join-Path $licenses 'sing-box.txt')
        }
        foreach ($name in $members.Keys) {
            $entry = $archive.GetEntry("$engineFolder/$name")
            if (-not $entry) {
                throw "$archiveName is missing $engineFolder/$name."
            }
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $members[$name])
        }
    } finally {
        $archive.Dispose()
    }

    $repository = 'https://github.com/SagerNet/sing-box'
    @(
        "sing-box $version"
        "Release: $repository/releases/tag/$tag"
        "Binary: $($asset.browser_download_url)"
        "SHA-256: $expectedHash"
        "Source: $repository/tree/$tag"
        "Source archive: $repository/archive/refs/tags/$tag.tar.gz"
    ) | Set-Content -LiteralPath (Join-Path $licenses 'sing-box-source.txt') -Encoding ascii

    $zipName = "$packageName-portable.zip"
    Compress-Archive -LiteralPath $bundle -DestinationPath (Join-Path $stage $zipName)
    $artifacts = @($zipName)
    if ($Installer) {
        $innoArchitecture = if ($architecture -eq 'arm64') { 'arm64' } else { 'x64compatible' }
        $icon = Join-Path $root 'assets/icon.ico'
        $installerScript = Join-Path $PSScriptRoot 'viabox.iss'
        $installerName = "$packageName-setup.exe"
        $installerPath = Join-Path $stage $installerName
        & $compiler /Qp "/DAppVersion=$($package.version)" "/DAppArchitecture=$innoArchitecture" "/DAppIcon=$icon" "/DBundleDirectory=$bundle" "/O$stage" "/F$packageName-setup" $installerScript
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $installerPath -PathType Leaf)) {
            throw 'Inno Setup failed to compile the installer.'
        }
        if ($SigningCertificateThumbprint) {
            & $signTool sign /fd SHA256 /sha1 $SigningCertificateThumbprint $installerPath
            if ($LASTEXITCODE -ne 0) {
                throw 'SignTool failed to sign the installer.'
            }
        }
        $artifacts += $installerName
    }

    foreach ($name in $artifacts) {
        $artifact = Join-Path $stage $name
        $digest = (Get-FileHash -LiteralPath $artifact -Algorithm SHA256).Hash.ToLowerInvariant()
        [IO.File]::WriteAllText("$artifact.sha256", "$digest  $name`n", [Text.Encoding]::ASCII)
    }
    foreach ($name in $artifacts) {
        $destination = Join-Path $outputPath $name
        Publish-PackageFile (Join-Path $stage $name) $destination
        Publish-PackageFile (Join-Path $stage "$name.sha256") "$destination.sha256"
        Write-Output $destination
    }
} finally {
    $stagePath = (Resolve-Path -LiteralPath $stage).Path
    if ([IO.Path]::GetDirectoryName($stagePath) -eq $outputPath -and [IO.Path]::GetFileName($stagePath) -eq $stageName) {
        Remove-Item -LiteralPath $stagePath -Recurse -Force
    }
}
