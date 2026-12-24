# YukiFiles

Shows what takes up your disk, like WizTree, for Linux.

    git clone https://github.com/xuefeng1331/YukiFiles
    cd YukiFiles
    cargo build --release
    ./target/release/yukifiles [folder]
    ./target/release/yukifiles --scan <folder>   # totals only, no window

To add it to the app launcher:

    install -Dm755 target/release/yukifiles ~/.local/bin/yukifiles
    install -Dm644 assets/yukifiles.desktop ~/.local/share/applications/yukifiles.desktop
    install -Dm644 assets/yukifiles.svg ~/.local/share/icons/hicolor/scalable/apps/yukifiles.svg

Keys: arrows, Page Up/Down, Home/End, Enter (open), Delete (move to Trash), F5 (rescan), Esc (cancel).

- Sizes are the space files report using, as in `du`. Btrfs compression and shared copies can make the total larger than what the drive says is used.
- A scan stays on one filesystem, including its btrfs subvolumes. Hard links count once.
- Trash needs `gio` (glib2); opening files needs `xdg-open`.

## License

MIT
