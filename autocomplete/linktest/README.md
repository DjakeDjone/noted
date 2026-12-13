Checks that llama.cpp links next to Noted's Cactus engine, that copying LFM2.5's cached state gives the same
output as decoding from scratch, and how long one keystroke takes (PLAN.md §9).

```sh
CACTUS_DIR=$(dirname $(ls ../../target/release/build/noted-*/out/libcactus.a | head -1)) cargo run --release -- model.gguf note.txt 4
```
