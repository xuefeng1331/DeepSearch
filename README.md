# DeepSearch

Shows what takes up your disk, like WizTree, for Linux.

    git clone https://github.com/xuefeng1331/DeepSearch
    cd DeepSearch
    cargo build --release
    ./target/release/deepsearch [folder]
    ./target/release/deepsearch --scan <folder>   # totals only, no window

To add it to the app launcher:

    install -Dm755 target/release/deepsearch ~/.local/bin/deepsearch
    mkdir -p ~/.local/share/applications
    sed "s|^Exec=|&$HOME/.local/bin/|" assets/deepsearch.desktop > ~/.local/share/applications/deepsearch.desktop
    install -Dm644 assets/deepsearch.svg ~/.local/share/icons/hicolor/scalable/apps/deepsearch.svg

Keys: arrows, Page Up/Down, Home/End, Enter (open), Delete (move to Trash), F5 (rescan), Esc (cancel).

- Sizes are the space files report using, as in `du`. Btrfs compression and shared copies can make the total larger than what the drive says is used.
- A scan stays on one filesystem, including its btrfs subvolumes. Hard links count once.
- Trash needs `gio` (glib2); opening files needs `xdg-open`.

## License

MIT
