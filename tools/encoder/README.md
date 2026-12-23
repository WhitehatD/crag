# The encoder

`crates/crag-find` holds a network of 2.5 MB that reads a note once, when it is saved, and says which
word pieces a question about the note would use. This folder trains it, writes the files the program
is built with, and judges what comes out.

A large encoder (268 MB, 67 million weights) says of half a million public texts what each is found by. The small one, two layers of BERT 128 numbers wide, learns to say the
same. Nothing private is trained on.

## What it was trained on

`sources.json` pins every file: its address at one revision, its SHA-256, its licence. `fetch.py`
takes nothing else.

| Source | Texts | What | Licence |
|---|---|---|---|
| [Natural Questions](https://github.com/google-research-datasets/natural-questions) | 75,025 | questions people asked, and the Wikipedia passage that answers each | CC BY-SA 3.0 |
| [SQuAD](https://rajpurkar.github.io/SQuAD-explorer/) | 18,890 | Wikipedia paragraphs, one question of each | CC BY-SA 4.0 |
| [Stack Exchange, questions](https://stackoverflow.com/help/licensing) | 130,000 | titles and bodies, mostly technical | CC BY-SA 2.5, 3.0 or 4.0, by the date of each post |
| [Stack Exchange, answers](https://huggingface.co/datasets/HuggingFaceH4/stack-exchange-preferences) | 130,000 | questions and best answers of twenty everyday sites, from cooking to law | the same |
| [CodeSearchNet](https://github.com/github/CodeSearchNet) | 70,000 | functions of open-source libraries and the comment above each | that of each library; the dataset lists them, and holds only code whose licence lets parts be passed on |
| [SNLI](https://nlp.stanford.edu/projects/snli/) and [MultiNLI](https://cims.nyu.edu/~sbowman/multinli/) | 40,000 | a sentence and one that follows from it | CC BY-SA 4.0; the Open American National Corpus licence, CC BY 3.0 and CC BY-SA 3.0 by section |
| [Simple English Wikipedia](https://simple.wikipedia.org/wiki/Wikipedia:Copyrights) | 60,000 | a sentence and its plainer form | CC BY-SA 3.0 and GFDL |

| Network | What of it is used | Licence |
|---|---|---|
| [`google/bert_uncased_L-2_H-128_A-2`](https://huggingface.co/google/bert_uncased_L-2_H-128_A-2) | training starts from it | Apache-2.0 |
| [`opensearch-neural-sparse-encoding-doc-v3-distill`](https://huggingface.co/opensearch-project/opensearch-neural-sparse-encoding-doc-v3-distill) | the small one learns from what it says; its vocabulary, which is BERT's, and its weight for each piece of a question are shipped as they are | Apache-2.0 |

Two things to know before relying on this list:

- Most of the texts are share-alike. None of them is in the program, only numbers learned from what
  another network says of them. Whether such numbers are bound by the texts' licences is not settled
  in law anywhere we know of.
- The large encoder was itself trained on sets this list avoids: its authors name MS MARCO, ELI5 and
  GooAQ among others. They publish the network under Apache-2.0, and that is what is relied on here.

Left out:

| Source | Why |
|---|---|
| ELI5 | Reddit posts, with no licence from those who wrote them |
| [GooAQ](https://github.com/allenai/gooaq) | its authors write that it "should not be used for any commercial purposes", although the licence file is Apache-2.0 |
| Google's sentence-compression | sentences of news articles; its repository states no licence |
| LoCoMo | CC BY-NC 4.0: it judges, and nothing is trained on it or fitted to it |

The first encoder, made for the prototype, had used the first three.

## Making it again

On Linux with 8 GB of memory and four processors. Labelling takes about three hours of such a machine
and can be split over as many as you like; training takes under two. The corpus comes out the same each
time (SHA-256 of its text `10c39f9f…c72a00`); the network does not to the last bit, since PyTorch adds up
in another order on another processor.

```sh
pip install torch transformers pyarrow tiktoken
python fetch.py raw                                   # 1.3 GB
python corpus.py raw corpus.jsonl.gz                  # 523,915 texts
python teach.py raw/teacher corpus.jsonl.gz 0 8       # part 0 of 8, and so on to 7
MALLOC_ARENA_MAX=2 python train.py raw corpus.jsonl.gz out.pt

python export.py words raw ../../crates/crag-find/model
python export.py encoder out.pt ../../crates/crag-find/model
python parity.py raw out.pt ../../crates/crag-find/tests/parity.json
cargo test -p crag-find --test golden -- --ignored    # writes tests/golden.txt again
cargo test -p crag-find
```

## Judging it

```sh
cargo build --release -p crag-find --example judge
python judge.py ../../target/release/examples/judge locomo10.json new.rows.json old.rows.json
```

`judge.py` asks LoCoMo's 630 questions of its 1,210 facts and compares two encoders question by
question, with the measures and verdicts of `bench/perf`. `fit.py` fits the weights of the ranking on
the owner's real prompts, and what an older note's place is worth to the newest on its subject. The
prompts are private: it runs on the owner's machine, and only the weights and the scores leave it.

With `--near together` or `--near ahead`, `judge.py` asks for the ranking that also goes by what the notes mean
(`rank_near`), and the example `judge` does with `--near <a file for the vectors> together`. The example `near` gives the
vectors themselves, of notes or of any texts. The weights of those two rankings, `TOGETHER` and `AHEAD`, were
fitted by a script that is not here yet: like `fit.py`, on 184 prompts and 109 searches of the owner, with two
more signs. `--near unasked` asks for what a prompt is given (`unasked.rs`). Its weights and its floor were learned from
295 other prompts of the owner by scripts that are not here either (`docs/design/footprint.md`, "Silence when no
note fits").

## The one that is shipped

10,000 steps on 523,915 texts, 22 December 2026: 1 hour 47 minutes on 4 vCPU of a Daytona sandbox,
after 2.9 hours of labelling spread over eight. `encoder.bin` has the SHA-256 `786d3e84…01b631`.

| | n | Prototype | Shipped | 95% interval of the change | Verdict |
|---|---|---|---|---|---|
| LoCoMo, right note among the first 3 | 630 | 73.3% | 74.1% | -0.3 to +1.9 | no worse |
| LoCoMo, 1/rank of the right note | 630 | 66.2% | 66.6% | -0.4 to +1.2 | no worse |
| LoCoMo, right note in the recall reply | 630 | 78.3% | 79.2% | -0.3 to +2.2 | no worse |
| Held-out questions, 1/rank and first (the prototype may have been trained on some) | 1,500 | 0.821, 79.7% | 0.821, 79.9% | | |

"Prototype" is its encoder with its ranking. Its encoder with the shipped ranking gives 73.5 / 66.6 /
79.0%, so on LoCoMo the change of texts costs nothing that can be measured. The large encoder itself
gives 0.832 and 81.1% on the held-out questions, and the texts' own words 0.756 and 73.3%.

A second run of 16,000 steps was stopped before its end and never judged: the first had met its mark.

On the owner's 351 real prompts and 204 searches the agent then made, asked on the owner's machine: 37.3%
among the first 3, 28.9% 1/rank, 61.3% in the recall reply, each prompt by weights that had not seen its
fifth of the time line. The weights in `rank.rs` are those `fit.py` gives on all of them, as this encoder
reads the notes. With the prototype's encoder it was 36.5, 28.4 and 61.8%.

## The network for pages

`vectors.py` writes `model/vectors.bin`, read only with the feature `vectors` of crag-find. It trains nothing: it
cuts down IBM's `granite-embedding-107m-multilingual` (Apache-2.0, pinned in the script), and counts words in
Wikipedia and in the question files above to choose its vocabulary. `docs/design/pages-bridge.md` has what it
finds and costs. `vectors.bin` has the SHA-256 `51276e93…a7ba634c`.

```sh
pip install torch transformers tokenizers pyarrow huggingface_hub
python vectors.py ../../crates/crag-find/model/vectors.bin ../../crates/crag-find/tests/vectors.jsonl
cargo test -p crag-find --features vectors
```
