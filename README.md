# Noted

A small Markdown editor with Obsidian-style live preview, built on [gpui](https://gpui.rs).
Markdown renders in place; syntax appears only where the caret is. Notes are plain `.md` files.

## Install

On x86-64 Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/DjakeDjone/noted/main/install.sh | sh
```

This installs the newest release to `~/.local/bin/noted`, with a launcher entry. To build from source instead
(needs Rust, cmake and clang), run `./install.sh` in a clone, or run Noted from it:

```sh
cargo run --release -- demo/Welcome.md   # a note, which may not exist yet
cargo run --release -- ~/notes           # a folder: adds it to the sidebar, which remembers it
```


## Most Useful/Unique Features
- WYSIWYG editor
- fulltext search
- Autocomplete by my own custom small model running locally ([model](https://huggingface.co/DjakeDjones/noted-autocomplete-model), [how it was trained](autocomplete/))
- Image alt text generation on insert
- Drafts without saving
- Rich format support (mermaid, code syntax highlighting…)
- Grammar checking for German and English
- Emoji support via picker (just write `:`)
