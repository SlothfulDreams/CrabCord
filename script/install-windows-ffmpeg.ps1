# Downloads FFmpeg's libraries for building CrabCord on a Windows GitHub
# Actions runner, and points the build (FFMPEG_DIR) and PATH at them.
#
# It's the LGPL build from the FFmpeg-Builds project, whose DLLs can ship
# beside CrabCord; `latest` is the newest build of that FFmpeg release.
$ErrorActionPreference = 'Stop'

$build = 'ffmpeg-n9.0-latest-win64-lgpl-shared-9.0'
Invoke-WebRequest "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/latest/$build.zip" -OutFile ffmpeg.zip -MaximumRetryCount 3 -RetryIntervalSec 5
Expand-Archive ffmpeg.zip -DestinationPath ffmpeg-dist
$dir = (Resolve-Path "ffmpeg-dist\$build").Path
"FFMPEG_DIR=$dir" | Out-File -FilePath $env:GITHUB_ENV -Append
"$dir\bin" | Out-File -FilePath $env:GITHUB_PATH -Append
