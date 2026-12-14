param([Parameter(Mandatory)][string]$Bundle)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$repository = 'https://github.com/lyc8503/sing-box-rules'
$refs = git ls-remote --heads $repository 'refs/heads/rule-set-*'
if ($LASTEXITCODE -ne 0) {
    throw "Could not resolve rule set branches from $repository."
}
$commits = @{}
foreach ($ref in $refs) {
    if ($ref -cmatch '^([0-9a-f]{40})\s+refs/heads/rule-set-(geoip|geosite)$') {
        $commits[$Matches[2]] = $Matches[1]
    }
}

$directory = Join-Path $Bundle 'rule-sets'
$licenses = Join-Path $Bundle 'licenses'
[IO.Directory]::CreateDirectory($directory) | Out-Null
[IO.Directory]::CreateDirectory($licenses) | Out-Null
$sources = @(
    'ViaBox bundled sing-box rule sets'
    'Upstream data: https://github.com/Loyalsoldier/v2ray-rules-dat'
    "Build instructions: $repository"
)
foreach ($file in 'geoip-cn.srs', 'geosite-cn.srs', 'geosite-google.srs', 'geosite-private.srs') {
    $commit = $commits[$file.Split('-')[0]]
    if (-not $commit) {
        throw "Missing rule set branch for $file."
    }
    $path = Join-Path $directory $file
    $url = "https://raw.githubusercontent.com/lyc8503/sing-box-rules/$commit/$file"
    Invoke-WebRequest -UseBasicParsing -TimeoutSec 60 -Uri $url -OutFile $path
    $data = [IO.File]::ReadAllBytes($path)
    if ($data.Length -le 4 -or [Text.Encoding]::ASCII.GetString($data, 0, 3) -cne 'SRS') {
        throw "Invalid rule set from $url."
    }
    $hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    $sources += @('', "$repository/blob/$commit/$file", "SHA-256: $hash")
}
$sources | Set-Content -LiteralPath (Join-Path $licenses 'rule-sets-source.txt') -Encoding ascii
