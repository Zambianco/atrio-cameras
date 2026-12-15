# Monta "pacote\Cameras": uma pasta que roda em qualquer Windows 10/11 de 64 bits, sem instalar nada.
# Rodar neste PC (precisa do Rust, do GStreamer e do Visual Studio Build Tools).
$ErrorActionPreference = 'Stop'
$g = "$env:LOCALAPPDATA\Programs\gstreamer\1.0\msvc_x86_64"
$pkg = (Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\*pkg-config*\*\bin" -Directory | Select-Object -First 1).FullName
$env:Path = "$env:USERPROFILE\.cargo\bin;$g\bin;$pkg;$env:Path"
$env:PKG_CONFIG_PATH = "$g\lib\pkgconfig"

Push-Location $PSScriptRoot
cargo build --release
$ok = $LASTEXITCODE -eq 0
Pop-Location
if (-not $ok) { throw 'A compilacao falhou.' }

$vs = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\2022\BuildTools\VC"
$dumpbin = (Get-ChildItem "$vs\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe" | Select-Object -Last 1).FullName
$crt = (Get-ChildItem "$vs\Redist\MSVC\*\x64\Microsoft.VC*.CRT" -Directory | Select-Object -Last 1).FullName
if (-not $dumpbin -or -not $crt) { throw 'Nao encontrei o Visual Studio Build Tools.' }

$out = "$PSScriptRoot\pacote\Cameras"
New-Item -ItemType Directory -Force "$out\gstreamer-1.0" | Out-Null
Copy-Item "$PSScriptRoot\target\release\cameras.exe" $out -Force

# So os plugins que o programa usa.
$plugins = 'coreelements', 'rtsp', 'rtp', 'rtpmanager', 'udp', 'tcp', 'videoparsersbad', 'd3d11',
    'libav', 'videoconvertscale', 'app', 'videotestsrc'
$queue = New-Object System.Collections.Queue
$queue.Enqueue("$out\cameras.exe")
foreach ($p in $plugins) {
    Copy-Item "$g\lib\gstreamer-1.0\gst$p.dll" "$out\gstreamer-1.0" -Force
    $queue.Enqueue("$g\lib\gstreamer-1.0\gst$p.dll")
}

# Copia as DLLs de que eles precisam, e as de que essas precisam, e assim por diante.
$seen = @{}
while ($queue.Count) {
    $deps = & $dumpbin /nologo /dependents $queue.Dequeue() |
        Where-Object { $_ -match '^\s+(\S+\.dll)\s*$' } | ForEach-Object { $_.Trim() }
    foreach ($d in $deps) {
        if ($seen[$d.ToLower()]) { continue }
        $seen[$d.ToLower()] = $true
        $src = "$g\bin\$d", "$crt\$d" | Where-Object { Test-Path $_ } | Select-Object -First 1
        if ($src) {
            Copy-Item $src $out -Force
            $queue.Enqueue($src)
        }
    }
}

# Nomes, ordem e visoes deste PC, para nao montar tudo de novo. A senha nao fica nesse arquivo.
$cfg = "$env:APPDATA\Cameras\config.toml"
if (Test-Path $cfg) {
    if (Select-String -Path $cfg -Pattern '^\s*password' -Quiet) { throw 'Ha uma senha no config.toml; nao vou empacotar.' }
    Copy-Item $cfg "$out\config-inicial.toml" -Force
}

$zip = "$PSScriptRoot\pacote\Cameras.zip"
Compress-Archive -Path $out -DestinationPath $zip -Force
$mb = (Get-ChildItem $out -Recurse -File | Measure-Object Length -Sum).Sum / 1MB
'Pronto: {0} ({1:N0} MB; zip com {2:N0} MB)' -f $out, $mb, ((Get-Item $zip).Length / 1MB)
