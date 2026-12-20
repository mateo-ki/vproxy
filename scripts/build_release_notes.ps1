param(
    [Parameter(Mandatory = $true)]
    [string]$Tag,

    [string]$Repo = "mateo-ki/vproxy",

    [Parameter(Mandatory = $true)]
    [string]$OutFile
)

$ErrorActionPreference = "Stop"

$versionClean = $Tag.TrimStart('v')
$escapedVer = [regex]::Escape($versionClean)
$baseUrl = "https://github.com/$Repo/releases/download/$Tag"

$changelog = ""
if (Test-Path "RELEASE_NOTES.md") {
    $rawNotes = Get-Content -Encoding utf8 "RELEASE_NOTES.md" -Raw
    if ($rawNotes -match "(?ms)(^#[ \t]+[^\r\n]*?\bv$escapedVer(?:\s|$)[^\r\n]*\r?\n.*?)(?=\r?\n---\r?\n(?:\s*\r?\n)*#\s|\Z)") {
        $changelog = $matches[1].Trim()
    }
}

if ([string]::IsNullOrWhiteSpace($changelog)) {
    $changelog = "# 🚀 VProxy $Tag 发布说明 / Release Notes"
}

function New-DownloadBadge {
    param(
        [string]$Alt,
        [string]$Label,
        [string]$Message,
        [string]$Color,
        [string]$Logo,
        [string]$AssetName
    )
    $query = "style=flat"
    if (-not [string]::IsNullOrWhiteSpace($Logo)) {
        $query += "&logo=$Logo&logoColor=white"
    }
    $badgeUrl = "https://img.shields.io/badge/$Label-$Message-$Color`?$query"
    $assetUrl = "$baseUrl/$AssetName"
    return "[![$Alt]($badgeUrl)]($assetUrl)"
}

$winBadges = @(
    (New-DownloadBadge -Alt "Windows Setup x64" -Label "Setup" -Message "x64" -Color "0078D6" -Logo "" -AssetName "vproxy-$versionClean-windows-x64-setup.exe"),
    (New-DownloadBadge -Alt "Windows Portable x64" -Label "Portable" -Message "x64" -Color "5BA4E5" -Logo "" -AssetName "vproxy-$versionClean-windows-x64-portable.zip")
) -join "<br>"

$macBadges = @(
    (New-DownloadBadge -Alt "macOS DMG Universal" -Label "DMG" -Message "Universal_%28Apple_Silicon_%26_Intel%29" -Color "000000" -Logo "apple" -AssetName "vproxy-$versionClean-darwin-universal.dmg"),
    (New-DownloadBadge -Alt "macOS CLI Universal" -Label "Archive" -Message "Universal_tar.gz" -Color "0EA5E9" -Logo "apple" -AssetName "vproxy-$versionClean-darwin-universal.tar.gz")
) -join "<br>"

$linuxBadges = @(
    (New-DownloadBadge -Alt "Linux AppImage x64" -Label "AppImage" -Message "x64" -Color "E95420" -Logo "linux" -AssetName "vproxy-$versionClean-x86_64.AppImage"),
    (New-DownloadBadge -Alt "Linux Deb x64" -Label "DebPackage" -Message "x64" -Color "D70A53" -Logo "debian" -AssetName "vproxy_${versionClean}-1_amd64.deb"),
    (New-DownloadBadge -Alt "Linux RPM x64" -Label "RpmPackage" -Message "x64" -Color "EE0000" -Logo "redhat" -AssetName "vproxy-${versionClean}-1.x86_64.rpm")
) -join "<br>"

$openwrtBadges = @(
    (New-DownloadBadge -Alt "OpenWrt IPK x86_64" -Label "IPK" -Message "x86__64" -Color "00B5E2" -Logo "openwrt" -AssetName "vproxy_${versionClean}_x86_64.ipk"),
    (New-DownloadBadge -Alt "OpenWrt IPK ARM64" -Label "IPK" -Message "ARM64" -Color "00B5E2" -Logo "openwrt" -AssetName "vproxy_${versionClean}_aarch64_generic.ipk"),
    (New-DownloadBadge -Alt "OpenWrt 25+ APK x86_64" -Label "APK" -Message "x86__64_%28OpenWrt_25%2B%29" -Color "0EA5E9" -Logo "openwrt" -AssetName "vproxy_${versionClean}_x86_64.apk"),
    (New-DownloadBadge -Alt "OpenWrt 25+ APK ARM64" -Label "APK" -Message "ARM64_%28OpenWrt_25%2B%29" -Color "0EA5E9" -Logo "openwrt" -AssetName "vproxy_${versionClean}_aarch64_generic.apk"),
    (New-DownloadBadge -Alt "LuCI IPK all" -Label "LuCI_IPK" -Message "all" -Color "10B981" -Logo "openwrt" -AssetName "luci-app-vproxy_${versionClean}_all.ipk"),
    (New-DownloadBadge -Alt "LuCI APK all" -Label "LuCI_APK" -Message "all" -Color "10B981" -Logo "openwrt" -AssetName "luci-app-vproxy_${versionClean}_all.apk"),
    (New-DownloadBadge -Alt "OpenWrt Static tar.gz x86_64" -Label "tar.gz" -Message "x86__64_musl" -Color "64748B" -Logo "openwrt" -AssetName "vproxy_${versionClean}_linux_x86_64_musl.tar.gz"),
    (New-DownloadBadge -Alt "OpenWrt Static tar.gz ARM64" -Label "tar.gz" -Message "ARM64_musl" -Color "64748B" -Logo "openwrt" -AssetName "vproxy_${versionClean}_linux_aarch64_generic_musl.tar.gz")
) -join "<br>"

$downloadSection = @"
---

**Download based on your OS:**

| OS | Download |
| :--- | :--- |
| Windows | $winBadges |
| macOS | $macBadges |
| Linux | $linuxBadges |
| OpenWrt | $openwrtBadges |
"@

$outDir = Split-Path -Parent $OutFile
if (-not [string]::IsNullOrWhiteSpace($outDir)) {
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null
}

$fullBody = "$changelog`n`n$downloadSection".Trim()
Set-Content -Path $OutFile -Value $fullBody -Encoding utf8
Write-Host "Generated release notes at $OutFile ($($fullBody.Length) chars)"
