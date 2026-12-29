<#
.SYNOPSIS
Copies GitHub releases (title, notes, prerelease flag and every asset) of
HJY-hajiyang/VDL-FSR to the GTAHub pull mirror at https://git.gtahub.st.
.DESCRIPTION
The GTAHub pull mirror only syncs git branches and tags, never GitHub Releases.
This script lists the published GitHub releases (oldest first), creates or updates
the release with the same tag on GTAHub, and downloads/uploads every missing or
size-mismatched asset.

Needs a GTAHub access token with the write:repository scope in GTAHUB_TOKEN
(GTAHub -> Settings -> Applications -> Generate New Token). A GitHub token is
optional in GITHUB_TOKEN (raises the API rate limit).
.PARAMETER Tag
Only copy the releases of these tags. Default: every published release.
.PARAMETER DryRun
Only print what would be created or uploaded; change nothing.
.EXAMPLE
$env:GTAHUB_TOKEN = '...'; .\scripts\mirror-gtahub.ps1
.EXAMPLE
.\scripts\mirror-gtahub.ps1 -Tag v0.6.2
#>
[CmdletBinding()]
param(
    [string[]]$Tag,
    [string]$GitHubRepo = 'HJY-hajiyang/VDL-FSR',
    [string]$MirrorApi = 'https://git.gtahub.st/api/v1/repos/HJY-hajiyang/VDL-FSR',
    [string]$Proxy = 'http://127.0.0.1:7890',
    [string]$Token = $env:GTAHUB_TOKEN,
    [string]$GitHubToken = $env:GITHUB_TOKEN,
    [switch]$DryRun,
    [switch]$Help
)

$ErrorActionPreference = 'Stop'
if ($Help) {
    Get-Help $PSCommandPath -Detailed
    return
}

$utf8 = New-Object Text.UTF8Encoding $false
$Curl = 'curl.exe'
$GitHubApi = "https://api.github.com/repos/$GitHubRepo"
$scratch = Join-Path ([IO.Path]::GetTempPath()) ('mirror-gtahub-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $scratch | Out-Null

function Write-Json([string]$Path, $Value) {
    [IO.File]::WriteAllText($Path, ($Value | ConvertTo-Json -Depth 6 -Compress), $utf8)
}

function Invoke-GitHub([string]$Path, [string]$OutFile) {
    $args = @('-sS', '--fail-with-body', '-m', '60', '-x', $Proxy, '-H', 'Accept: application/vnd.github+json')
    if ($GitHubToken) { $args += @('-H', "Authorization: Bearer $GitHubToken") }
    $args += @('-o', $OutFile, "$GitHubApi$Path")
    & $Curl @args
    if ($LASTEXITCODE -ne 0) { throw "GitHub GET $Path failed: $(Get-Content -Raw $OutFile -ErrorAction SilentlyContinue)" }
    return [IO.File]::ReadAllText($OutFile, $utf8) | ConvertFrom-Json
}

function Invoke-Mirror([string]$Method, [string]$Path, $Body, [int[]]$Ok = @(200, 201)) {
    if (-not $Token -and $Method -ne 'GET') { throw 'GTAHUB_TOKEN is not set (GTAHub access token with write:repository scope).' }
    $out = Join-Path $scratch 'mirror.out'
    $err = Join-Path $scratch 'mirror.err'
    $args = @('-sS', '-m', '120', '-x', $Proxy, '-X', $Method, '-H', 'Accept: application/json',
        '-o', $out, '-w', '%{http_code}')
    if ($Token) { $args += @('-H', "Authorization: token $Token") }
    if ($null -ne $Body) {
        $json = Join-Path $scratch 'body.json'
        Write-Json $json $Body
        $args += @('-H', 'Content-Type: application/json; charset=utf-8', '--data-binary', "@$json")
    }
    $args += "$MirrorApi$Path"
    $code = (& $Curl @args 2>$err | Out-String).Trim()
    $text = if (Test-Path $out) { [IO.File]::ReadAllText($out, $utf8) } else { '' }
    if ($Method -eq 'GET' -and $code -eq '404') { return $null }
    if ($Ok -notcontains [int]$code) { throw "GTAHub $Method $Path failed: HTTP $code $text $(Get-Content -Raw $err -ErrorAction SilentlyContinue)" }
    if ($text) { return $text | ConvertFrom-Json }
    return $null
}

function Send-Asset([int]$ReleaseId, [string]$Path) {
    $name = Split-Path $Path -Leaf
    $uri = "$MirrorApi/releases/$ReleaseId/assets?name=$([Uri]::EscapeDataString($name))"
    $config = Join-Path $scratch 'curl.cfg'
    [IO.File]::WriteAllText($config, "proxy = `"$Proxy`"`nheader = `"Authorization: token $Token`"`n", $utf8)
    $out = & $Curl -sS --fail-with-body -m 600 -K $config -X POST -F "attachment=@$Path" $uri 2>&1
    if ($LASTEXITCODE -ne 0) { throw "Uploading $name failed: $out" }
}

try {
    $releases = @(Invoke-GitHub '/releases?per_page=100' (Join-Path $scratch 'gh.json'))
    $releases = @($releases | Where-Object { -not $_.draft } | Sort-Object { [datetime]$_.published_at })
    if ($Tag) { $releases = @($releases | Where-Object { $Tag -contains $_.tag_name }) }
    if (-not $releases.Count) { Write-Host 'No published GitHub releases matched.'; return }
    Write-Host "GitHub releases to copy: $($releases.Count)"

    foreach ($gh in $releases) {
        $tag = $gh.tag_name
        $fields = @{ tag_name = $tag; name = $gh.name; body = $gh.body; draft = $false; prerelease = [bool]$gh.prerelease }
        $escaped = [Uri]::EscapeDataString($tag)
        $mirror = $null
        if (-not $DryRun) {
            $mirror = Invoke-Mirror GET "/releases/tags/$escaped"
            if ($mirror) {
                $same = ($mirror.name -eq $gh.name) -and ($mirror.body -eq $gh.body) -and ([bool]$mirror.prerelease -eq [bool]$gh.prerelease) -and (-not $mirror.draft)
                if (-not $same) {
                    $mirror = Invoke-Mirror PATCH "/releases/$($mirror.id)" $fields
                    Write-Host "${tag}: release updated."
                }
            } else {
                $mirror = Invoke-Mirror POST '/releases' $fields
                Write-Host "${tag}: release created."
            }
        } else {
            $mirror = Invoke-Mirror GET "/releases/tags/$escaped"
            Write-Host "${tag}: $(if ($mirror) { 'exists' } else { 'would create' }) | assets: $($gh.assets.Count)"
        }

        $have = @{}
        if ($mirror) { foreach ($a in @($mirror.assets)) { if ($a) { $have[$a.name] = $a } } }
        foreach ($asset in @($gh.assets)) {
            $existing = $have[$asset.name]
            if ($existing -and [int64]$existing.size -eq [int64]$asset.size) { continue }
            $sizeMb = [math]::Round($asset.size / 1MB, 1)
            if ($DryRun) {
                Write-Host "  would upload $($asset.name) ($sizeMb MB)"
                continue
            }
            if ($existing) {
                Invoke-Mirror DELETE "/releases/$($mirror.id)/assets/$($existing.id)" $null | Out-Null
            }
            $file = Join-Path $scratch $asset.name
            if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file -Force }
            $dl = @('-sS', '-L', '--fail', '-m', '1800', '-x', $Proxy, '-H', 'Accept: application/octet-stream')
            if ($GitHubToken) { $dl += @('-H', "Authorization: Bearer $GitHubToken") }
            $dl += @('-o', $file, $asset.url)
            & $Curl @dl
            if ($LASTEXITCODE -ne 0) { throw "${tag}: downloading $($asset.name) failed." }
            if ((Get-Item -LiteralPath $file).Length -ne [int64]$asset.size) { throw "${tag}: $($asset.name) downloaded with the wrong size." }
            Send-Asset $mirror.id $file
            Remove-Item -LiteralPath $file -Force
            Write-Host "  uploaded $($asset.name) ($sizeMb MB)"
        }
    }
    Write-Host $(if ($DryRun) { 'Dry run complete.' } else { 'GTAHub releases are up to date.' })
} finally {
    Remove-Item -LiteralPath $scratch -Recurse -Force -ErrorAction SilentlyContinue
}
