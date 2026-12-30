# 產生可上傳到 Microsoft Store 的 MSIX。需要 Rust 與 Windows SDK。
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$out = Join-Path $root 'target\msix'
$stage = Join-Path $out 'stage'

function Invoke-Tool($exe, $arguments) {
    & $exe @arguments
    if ($LASTEXITCODE -ne 0) { throw "$exe 失敗（代碼 $LASTEXITCODE）" }
}

$sdk = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\makeappx.exe" -ErrorAction SilentlyContinue |
    Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1
if (-not $sdk) { throw '找不到 makeappx.exe，請先安裝 Windows SDK' }
$bin = $sdk.DirectoryName

$cargo = Get-Content (Join-Path $root 'Cargo.toml') -Raw -Encoding UTF8
if ($cargo -notmatch '(?m)^version = "([1-9]\d*\.\d+\.\d+)"') { throw 'Cargo.toml 的版本須為 x.y.z，且 x 不能是 0（商店規定）' }
# 第四碼保留給商店，必須是 0
$version = "$($Matches[1]).0"

$identity = Import-PowerShellDataFile (Join-Path $PSScriptRoot 'identity.psd1')
$manifest = Get-Content (Join-Path $PSScriptRoot 'AppxManifest.xml') -Raw -Encoding UTF8
foreach ($key in $identity.Keys) {
    $manifest = $manifest.Replace("{{$key}}", [Security.SecurityElement]::Escape($identity[$key]))
}
$manifest = $manifest.Replace('{{Version}}', $version)

Invoke-Tool cargo @('build', '--release', '--locked', '--manifest-path', (Join-Path $root 'Cargo.toml'))

if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item $stage -ItemType Directory -Force | Out-Null
[IO.File]::WriteAllText((Join-Path $stage 'AppxManifest.xml'), $manifest)
Copy-Item (Join-Path $root 'target\release\pdf2excel.exe') $stage
Copy-Item (Join-Path $PSScriptRoot 'Assets') $stage -Recurse

# 建立資源索引，Windows 才會依螢幕縮放挑選對應尺寸的圖示
$config = Join-Path $out 'priconfig.xml'
Invoke-Tool (Join-Path $bin 'makepri.exe') @('createconfig', '/cf', $config, '/dq', 'zh-TW', '/o')
# 圖示全部留在主套件，不要拆成資源套件
$xml = [xml](Get-Content $config -Raw)
$packaging = $xml.SelectSingleNode('/resources/packaging')
if ($packaging) { [void]$packaging.ParentNode.RemoveChild($packaging) }
$xml.Save($config)
Invoke-Tool (Join-Path $bin 'makepri.exe') @('new', '/pr', $stage, '/cf', $config, '/of', (Join-Path $stage 'resources.pri'), '/mn', (Join-Path $stage 'AppxManifest.xml'), '/o')

$package = Join-Path $out "pdf2excel_${version}_x64.msix"
Invoke-Tool (Join-Path $bin 'makeappx.exe') @('pack', '/d', $stage, '/p', $package, '/o')

Write-Host "完成：$package"
if ($identity.Name -like 'TODO*') {
    Write-Warning 'identity.psd1 還是範例值，這個套件不能上傳。請先填入 Partner Center 的產品身分識別。'
}
