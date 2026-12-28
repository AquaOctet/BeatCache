<img src="apps/desktop/src-tauri/icons/128x128@2x.png" width="96" alt="">

# BeatCache

**Find the right sample without digging through folders.**

Sample collections grow faster than anyone can sort them, and the sound you need
is in a pack you forgot about. BeatCache listens to your sample folders, works
out what is in them, and lets you search, preview and drag sounds into your DAW.
It is a desktop app for Mac and Linux.

Your samples are only ever read: BeatCache does not move, rename or change them.
The listening happens on your own computer, and nothing is uploaded.

## What it does

- **Sorts by sound.** Kicks, snares, hi-hats, bass, pads, vocals and so on, plus
  BPM, key, length and loudness, and whether something is a loop or a one-shot.
- **Finds similar sounds.** Pick a sample and see what else sounds like it, in
  the same folder or your whole library.
- **Plays as you browse.** Click a sample or use the arrow keys to hear it. The
  waveform shows the bars and beats of a loop.
- **Follows your song's tempo.** Type in your project's BPM and loops play at
  that speed. *Re-pitch* works like a record, *Stretch* keeps the pitch.
- **Drags what you hear.** Drop one sample or a whole selection into your DAW.
  At your project's BPM, you get a new WAV with the tempo in its name.
- **Learns from you.** Wrong category? Change it in the list. After some
  corrections, press **Retrain now** and BeatCache sorts the rest again with
  what you taught it.

It reads WAV, AIFF, FLAC, MP3, OGG, M4A and CAF files.

## Get it

**[Download the newest version](https://github.com/AquaOctet/BeatCache/releases/latest)**
(also on [GitLab](https://gitlab.com/void-realm-solutions/beatcache-downloads/-/releases))

| Your system | File |
| --- | --- |
| Mac with Apple silicon (M1 or newer) | `macos_arm64.dmg` |
| Windows 10 or 11 (x86-64) | `windows_amd64.exe` |
| Ubuntu 24.04, Debian 13 or newer | `linux_amd64.deb` |
| Fedora 43 or newer, openSUSE, Red Hat 10 | `linux_amd64.rpm` |
| Other recent Linux | `linux_amd64.AppImage`, runs without installing |

For Linux on ARM, take the same file with `linux_arm64`. The
[release notes](https://github.com/AquaOctet/BeatCache/releases/latest) have the
install commands.

**First start on a Mac:** macOS blocks the app, because it is not notarized by
Apple. Open it once, then go to System Settings, Privacy & Security, and choose
**Open Anyway**.

**First start on Windows:** the installer is not signed, so Windows may warn
about an unknown publisher. Click **More info**, then **Run anyway**.

## First steps

1. Click **+** next to **Folders** and choose a folder with samples.
2. Start browsing right away. Categories and similar sounds fill in while
   BeatCache works through the folder, which can take a while for a big library.
3. Click a sound to hear it, and drag it into your DAW when you like it.
   **Space** pauses it and plays on. The volume in the player is for listening
   only and changes no file.

To work at your song's tempo, set **Project BPM** in the player and switch it
on. The WAV files made this way are kept in a folder called `BeatCache Loops` in
your music folder. BeatCache never deletes them, because your songs may be using
them.

## Good to know

- **It guesses, and it can be wrong.** How often the categories are right has
  not been measured yet. Sounds it is unsure about are marked "uncertain", and a
  BPM can come out at half or double the real one. You can correct both.
- **Linux is less tested than the Mac.** It has been tried in containers, not
  yet on a real desktop with a DAW.
- **Windows is new.** Each version is installed, started and tested on a Windows
  server, but dragging into a DAW has not been tried on a real PC yet.
- **No Intel Macs** for now.
- **Some files cannot be read**, for example damaged ones. They are marked as
  failed, and the rest carries on.
- **It checks for updates** by asking GitLab for the newest version, at most
  once a day. It sends nothing about you or your samples and installs nothing by
  itself. You can turn this off under the gear at the top right.

## For developers

BeatCache is a Rust engine with a Tauri 2 and React app on top. How to build,
check and release it is in [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md). Work by
others that it includes is listed in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

## License

BeatCache is open source under the [MIT License](LICENSE).
