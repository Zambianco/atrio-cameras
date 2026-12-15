# Abre o app de câmeras (usa o GStreamer instalado nesta máquina).
$g = "$env:LOCALAPPDATA\Programs\gstreamer\1.0\msvc_x86_64"
$env:Path = "$g\bin;$env:Path"
$env:GST_PLUGIN_PATH = "$g\lib\gstreamer-1.0"
& "$PSScriptRoot\target\release\cameras.exe"
