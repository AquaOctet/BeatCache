# Tauri lists the files in models/ in the package, but not the folder itself, so
# rpm would leave both folders behind. During an upgrade they are not empty.
rmdir /usr/lib/BeatCache/models /usr/lib/BeatCache 2>/dev/null || :
