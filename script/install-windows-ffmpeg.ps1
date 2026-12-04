# Downloads FFmpeg's libraries for building CrabCord on a Windows GitHub
# Actions runner, and points the build (FFMPEG_DIR) and PATH at them.
#
# It's the LGPL build from the FFmpeg-Builds project, whose DLLs can ship
# beside CrabCord; `latest` is the newest build of that FFmpeg release.
$ErrorActionPreference = 'Stop'

$build = 'ffmpeg-n9.1-latest-win64-lgpl-shared-9.1'
Invoke-WebRequest "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/$build.zip" -OutFile ffmpeg.zip -MaximumRetryCount 3 -RetryIntervalSec 5
Expand-Archive ffmpeg.zip -DestinationPath ffmpeg-dist
$dir = (Resolve-Path "ffmpeg-dist\$build").Path
"FFMPEG_DIR=$dir" | Out-File -FilePath $env:GITHUB_ENV -Append
"$dir\bin" | Out-File -FilePath $env:GITHUB_PATH -Append

# bindgen, run by ffmpeg-sys-next's build script, recurses deep enough over
# FFmpeg's headers to overflow Windows' 1 MB main-thread stack unless the
# build scripts are optimised.
"CARGO_PROFILE_DEV_BUILD_OVERRIDE_OPT_LEVEL=3" | Out-File -FilePath $env:GITHUB_ENV -Append
"CARGO_PROFILE_RELEASE_BUILD_OVERRIDE_OPT_LEVEL=3" | Out-File -FilePath $env:GITHUB_ENV -Append
