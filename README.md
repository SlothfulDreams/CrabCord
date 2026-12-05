# CrabCord

An open-source, native Discord client written in Rust with
[GPUI](https://gpui.rs) and [GPUI Kit](https://github.com/longbridge/gpui-kit):
a GPU-rendered UI talking to Discord's gateway and REST API directly.

CrabCord is meant to be extended by the people who use it. Extensions aren't
in yet; they're where the project is headed.

## Features

### Chat

- Servers, channels, threads, forums, direct messages and group chats, with
  unread and mention counts.
- Discord's markdown, embeds, invites, polls, stickers, custom and animated
  emoji, reactions and super reactions, and who reacted.
- Emoji drawn as Twemoji, as in Discord, and Frequently Used shared with
  your other Discord clients.
- Reply, edit, delete, pin, forward and save messages; start a thread or a
  forum post from one, or a thread from the message box. Schedule a message
  to send later.
- Upload files by picking, dropping or pasting them, with alt text for
  pictures. Record and play voice messages.
- Videos (H.264, HEVC, VP8, VP9, AV1) and audio files play in chat, with
  full screen for video.
- Emoji, GIF and sticker pickers, and completions for mentions, channels,
  emoji and slash commands.
- Apps: slash commands, buttons, menus and forms.
- Search, pinned messages, a mentions inbox and saved messages.
- Spellcheck in 20 languages, and text-to-speech for messages and
  notifications.
- Compact mode, font size, zoom, a 24-hour clock, and switches for embeds,
  inline media, animated emoji and reduced motion.
- A quick switcher and keyboard shortcuts for moving between channels and
  servers, listed in Discord's Keyboard Combos (Ctrl + /).

### Voice, video and streaming

- Voice and video calls in servers and direct messages, with Discord's
  end-to-end encryption (DAVE).
- Go Live: share a screen or window with a quality picker, and send one
  app's sound with it on Linux and Windows.
- Watch other people's streams and cameras, and pop one out into its own
  window.
- Noise suppression, echo cancellation and automatic gain control.
- Push-to-talk that works in the background, on Wayland too (through the
  XDG GlobalShortcuts portal).
- Per-user volume and local mute, and camera background blur.
- Optional GPU video encoding (VAAPI, NVENC, Quick Sync, VideoToolbox, AMF,
  Media Foundation) through FFmpeg.
- Stage channels, the soundboard, and activities.
- A bar offering to rejoin the voice channel you were in when you last
  left.
- Server mute, deafen, move and disconnect, for those allowed to.

### Servers

- Create a server, look up invites, and browse Server Discovery with a
  preview before joining.
- Invite friends from a list of the people you talk to, or copy the link.
- Server banners, badges, the event under way, the Boost Goal bar and the
  Server Boosts page above the channels.
- Server tags: see a tag's server, adopt it, or join it.
- Drag servers, folders, channels and categories to reorder them.
- Notification settings per server and channel; hide muted channels.
- Nicknames and per-server profiles.
- Events, Channels & Roles, Browse Channels and the Server Guide.
- Server Settings: roles, channel permissions, emoji, stickers, the
  soundboard, members, invites, bans, the audit log, AutoMod, webhooks and
  integrations, scheduled events, the welcome screen, onboarding, safety,
  the server tag, the server template, Community Overview and Insights.
- The App Directory: add apps to a server or to your account.
- Publish announcements and follow announcement channels.

### Friends and profiles

- Friends list with Active Now, friend nicknames, notes and message
  requests.
- Profiles with banners, profile themes, avatar decorations and profile
  effects, and badges with their tiers and progress.
- What friends play on Spotify, with Play on Spotify and Listen Along.
- Start a group DM from a DM, or add friends to one.
- Edit your own: display name, avatar, banner, bio and pronouns.
- Block, report users and messages, and moderate from the user menu.

### Account and settings

- Several accounts, switched from inside the app, with your token kept in
  the OS keyring.
- Change your password and email; set up an authenticator app, backup codes
  and SMS for two-factor sign-in.
- Devices, Authorized Apps, Connections, Privacy & Safety and Activity
  Privacy.
- Discord's Light, Ash, Dark and Onyx themes and its Nitro colour themes,
  following the theme your account uses; streamer mode, and keybinds you
  can change.
- Nitro, the Shop and Quests, with the quests on offer and their rewards.

### Desktop

- A tray icon with close to tray, and the unread count on the tray,
  taskbar or Dock.
- Desktop notifications with sounds for messages and calls.
- Rich Presence for games and apps that use the Discord SDK.

## Building

You need a recent stable Rust toolchain and FFmpeg. If the build stops with
`FFmpeg not found`, install FFmpeg.

**Linux** (Debian/Ubuntu package names; see `script/install-linux-deps.sh`):

```sh
./script/install-linux-deps.sh
cargo run --release
```

On Arch: `alsa-lib cmake clang libxkbcommon wayland vulkan-icd-loader
webkit2gtk-4.1 libsecret pipewire v4l-utils ffmpeg`. An AUR-style `PKGBUILD`
is in `packaging/aur`.

**macOS / Windows:** install CMake and LLVM/Clang (BoringSSL is built from
source) and FFmpeg's libraries, then `cargo run --release`. On macOS that's
`brew install ffmpeg pkg-config`; on Windows, unpack a shared FFmpeg build
(such as the LGPL one from
[FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds/releases)),
point `FFMPEG_DIR` at it and add its `bin` folder to `PATH`.

FFmpeg plays the videos in chat (H.264, HEVC, VP8, VP9, AV1).

**Bundled FFmpeg:** `cargo run --release --features bundled-ffmpeg` compiles
FFmpeg from source and links it into the binary, so nothing has to be
installed to run it; the Linux and macOS release builds are made this way.
It needs `nasm`, `make`, `perl`, `git` and dav1d (for AV1) instead of
FFmpeg's libraries, and adds a couple of minutes to the first build. To
build dav1d into the binary as well, run `script/build-dav1d.sh PREFIX` (it
needs `meson` and `ninja`) and set `PKG_CONFIG_PATH=PREFIX/lib/pkgconfig`.
A bundled FFmpeg has no GPU encoders.

**Hardware video encoding** (VAAPI, NVENC, Quick Sync, VideoToolbox, AMF or
Media Foundation, through FFmpeg) is opt-in: build with
`cargo run --release --features hardware-encoding`.
Without it, or when no GPU encoder opens, video is encoded with OpenH264.

Release builds for Linux, Windows and macOS (Apple Silicon and Intel) are
produced by `.github/workflows/release.yml` when a `v*` tag is pushed. Run
by hand from the Actions tab, it builds them without publishing a release.

The Linux release has FFmpeg built in and is built on Ubuntu 24.04, so it
needs glibc 2.39 or newer, WebKitGTK 4.1, PipeWire and ALSA: Ubuntu 24.04,
Debian 13, Fedora 40, Arch and newer have them all. The `.deb` lists the
packages it needs.

Text-to-speech on Linux uses speech-dispatcher (`spd-say`) or
`espeak-ng`; install one to have messages read aloud.

## Testing

```sh
cargo test --workspace                 # unit tests
cargo test --workspace -- --ignored    # also talk to the real Discord endpoints
```

## License

MIT — see [LICENSE](LICENSE). CrabCord is not affiliated with or endorsed by
Discord Inc. Release builds include FFmpeg under the LGPL — see
[packaging/NOTICE](packaging/NOTICE). The bundled symbols font is a subset of Noto fonts under the SIL
Open Font License — see [crates/app/fonts/OFL.txt](crates/app/fonts/OFL.txt).
Emoji are [Twemoji](https://github.com/jdecked/twemoji) (CC-BY 4.0), as a
font built by [twemoji-colr-font](https://github.com/Nerixyz/twemoji-colr-font)
and downloaded the first time CrabCord starts.
