# Third-party files

Noted is licensed under the GNU General Public License, version 3 or later (see `LICENSE`).
Its binary also contains these files, which are under their own licenses:

| What | Where it comes from | License |
|---|---|---|
| German grammar rules (`de_rules.bin`, `de_tokenizer.bin`) | [nlprule 0.6.4](https://github.com/bminixhofer/nlprule/releases/tag/0.6.4), built from [LanguageTool](https://languagetool.org) 5.2 | LGPL-2.1 |
| German Hunspell dictionary (igerman98) | [wooorm/dictionaries](https://github.com/wooorm/dictionaries/tree/8cfea406b505e4d7df52d5a19bce525df98c54ab/dictionaries/de), © Björn Jacke | GPL-2.0 or GPL-3.0 |
| Inter, JetBrains Mono | `assets/fonts` | SIL Open Font License 1.1 (`assets/fonts/*-LICENSE.txt`) |

`build.rs` downloads the grammar rules and the dictionary when you build, and checks them against fixed hashes.

When you turn on autocomplete or image descriptions, Noted downloads these models once. They are not part of the binary:

| Model | License |
|---|---|
| [noted-autocomplete-model](https://huggingface.co/DjakeDjones/noted-autocomplete-model), fine-tuned from [LiquidAI/LFM2.5-230M-Base](https://huggingface.co/LiquidAI/LFM2.5-230M-Base) | LFM Open License v1.0 |
| [LiquidAI/LFM2.5-VL-1.6B-GGUF](https://huggingface.co/LiquidAI/LFM2.5-VL-1.6B-GGUF) | LFM Open License v1.0 |

The LFM Open License is free to use, except for commercial use by companies with more than $10M in annual revenue.
