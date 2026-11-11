# Downloads FFmpeg's libraries for building CrabCord on a Windows GitHub
# Actions runner, and points the build (FFMPEG_DIR) and PATH at them.
$ErrorActionPreference = 'Stop'

$version = '8.0'
Invoke-WebRequest "https://github.com/GyanD/codexffmpeg/releases/download/$version/ffmpeg-$version-full_build-shared.7z" -OutFile ffmpeg.7z
7z x ffmpeg.7z -offmpeg-dist
$dir = (Get-ChildItem ffmpeg-dist -Directory | Select-Object -First 1).FullName
"FFMPEG_DIR=$dir" | Out-File -FilePath $env:GITHUB_ENV -Append
"$dir\bin" | Out-File -FilePath $env:GITHUB_PATH -Append
