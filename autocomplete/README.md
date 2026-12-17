# Autocomplete model

The scripts that trained the model behind Noted's autocomplete
([DjakeDjones/noted-autocomplete-model](https://huggingface.co/DjakeDjones/noted-autocomplete-model)). You don't need
them to build or run Noted: the app downloads the finished model.

`PLAN.md` has the decisions, the measurements and the commands, in order. In short: LFM2.5-230M-Base was fine-tuned on
English and German notes, web text, Wikipedia and synthetic notes, then quantized to IQ4_XS (144 MB).

- `data/`: building the training mix (`prepare.py`), synthetic notes (`synth.py`), tokenizing (`tokenize_arm.py`)
- `kaggle/`: the training and DPO kernels, run on Kaggle's free T4s
- `eval/`: the eval cases and the scripts that score a model on them

The Kaggle datasets (`fri3dl/noted-autocomplete-*`) and the Hugging Face repo with the corpus and checkpoints
(`DjakeDjones/noted-autocomplete`) are private. To train again, rebuild the rows with `data/`, upload them as your
own Kaggle dataset, and change `dataset_sources` and `id` in the `kernel-metadata.json` files. `prepare.py --notes`
takes any folder of your own Markdown notes.
