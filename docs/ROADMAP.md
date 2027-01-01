# Roadmap

This document describes the current feature set and planned work. Plans may change.

## V1: Windows foundation (current)

- **Capture:** Continuous single-monitor recording with automatic recovery, HDR to SDR conversion, and hybrid graphics support.
- **Encoding:** Hardware-accelerated H.264, HEVC, and AV1 through a native backend where available, with a universal backend for all major graphics cards.
- **Audio:** A single mixed track by default, or up to six tracks with per-app capture and exclusion.
- **Replay buffer:** RAM-based buffering with duration and memory limits, plus crash-safe MP4 and MKV writing. It can follow your games, save fixed lengths with their own shortcuts, and keep the clips within a space limit.
- **Interface:** Dashboard, clip gallery, player, lossless and frame-accurate trimming, first-time setup, and appearance options, in English and Turkish.
- **Installer:** Per-user installation without administrator rights.

## V1.1: Broader native encoding

- **More native encoder backends:** Extend direct hardware encoding, including advanced quality and rate-control options, to more graphics cards. These cards already work through the universal backend.
- **Opus audio:** Add Opus as an alternative to AAC.
- **Optional elevated mode:** Let global hotkeys work while an application running as administrator is in focus. The interface will continue to run without elevated rights, and access to the engine will remain limited to the signed-in user.

## V2: New platforms and formats

- **Linux support:** Screen and per-app audio capture through PipeWire and desktop portals, with hardware encoding on Wayland and X11.
- **Native 10-bit HDR:** HDR recording and playback with HEVC Main10 and 10-bit AV1.

## Under consideration

These ideas are not scheduled for a version yet. The first groups come first.

### Trust

- **Signed installer:** Apply to [SignPath Foundation](https://signpath.org/terms.html), which signs open source projects for free, so that Windows no longer warns about an unknown publisher. It needs two-factor authentication on GitHub, a "Code signing policy" section with a privacy statement in the README, releases built by CI, and a manual approval for each release. SignPath decides case by case and expects some public reputation. Ask them about dependencies under WTFPL (`ffmpeg-next`) and CC0 (`notify`).

### Automatic clips for more games

- **League of Legends:** Read kills and multi-kills from the [Live Client Data API](https://developer.riotgames.com/docs/lol#game-client-api) that the game itself serves on `127.0.0.1:2999`. It is free and needs no API key. Register Retrace in the Riot Developer Portal before the release, as Riot's [policy](https://developer.riotgames.com/policies/general) asks.
- **Rocket League:** Find out which official source reports goals and saves.

### Recording

- **Separate game, microphone, and voice chat tracks** without manual routing.
- **Recording by hand,** with a shortcut to start and stop.
- **Settings for each game,** and adding a game by hand.

### Editing and sharing

- **A better video editor in the app:** Volume for each track, slow motion in the exported clip, text, and a vertical 9:16 format.
- **A better player page for shared clips:** `web/player` is very plain now. It needs controls of its own (play, seek with a preview, volume, speed, quality, full screen, keyboard), a layout for phones, a readable title instead of the file name, and a way to report or download a clip.
- **Sharing by Google Drive for everyone:** It is built in, but while the Google Cloud project is in testing, only the listed test users can connect, and they have to connect again every 7 days. Publishing the app there needs a home page and a privacy policy. Before that, the player page needs a limit to clips from Retrace, because it plays any public video in Drive now.
- **Sharing by YouTube:** Unlisted videos on the user's own channel, which play inside Discord. Since [November 2026](https://developers.google.com/youtube/data/revision_history) this needs no audit by Google, but all users together get 100 uploads a day until Google grants more. YouTube's [developer policies](https://developers.google.com/youtube/terms/developer-policies-guide) ask for a title and visibility that the user can change, a "made for kids" choice, a notice about its rules, and a privacy policy.
