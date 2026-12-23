# Pages: does the right page come with the prompt?

Three projects that do not exist, their note pages, what people typed to their agent there, and a runner that measures without
any model which pages a finder hands over. Everything here is invented. The set is in one folder (`PAGES_SET`, or this one):

| | |
|---|---|
| `pages/a.jsonl`, `b`, `c` | the pages: 150 of a ferry ticketing company, 85 of a greenhouse nursery, 225 of a group that measures water in caves |
| `sessions/*.jsonl` | past sessions that opened pages on some day, as they stood that day |
| `open.jsonl` | 360 prompts to look at and tune on: 270 with an answer in the notes, 30 without, 60 that need no page |
| `sealed/sealed.zip` | 300 prompts that decide: 216, 24 and 60. Scrambled, so that a search over the folder does not turn them up. `sealed/opened.log` says who opened them and why |

```sh
python -I run.py --arm words="python -I /abs/words.py"           # the open questions, each project in its own layout
python -I run.py --layout all --arm mine="/abs/finder --batch"   # the same pages in all four layouts
python -I run.py --hook crag="python -I /abs/crag.py /abs/crag"  # the program itself, through its prompt hook
python -I run.py --set sealed --why "final, run 1" --arm mine=...
python -I run.py --compare runs/x/mine.jsonl runs/x/words.jsonl  # paired bootstrap, 95%
python -I fit.py /abs/pages                                      # the weights of crag_find::pages
```

`python -I run.py --help` says how an arm is called and what each figure means. `worlds.py` lays the projects out on disk by itself
too, for a test with an agent: private home, repository, past transcripts.

## Rules

1. Nobody tunes on the sealed questions, looks at them, or reads the rows of a sealed run one by one before the end. No page is asked for
   on both sides, and pages that look alike or replace each other are on the same side, so a finder cannot learn a deciding page.
2. A finder is judged in the layout each project has of its own (`native`). `--layout all` shows whether it depends on one tool.
3. The figure that decides is `three`: a right page among the first three shown. Beside it always: `quiet` on the prompts that need no page, `wrong`, `outdated`, tokens, ms.
4. What an arm hands over is read from its text, so a page counts only if the agent could open it from what it was given.

## How it was made

- **Outline, pages, past sessions, prompts**: Claude Opus 5.6, one fresh session for each batch, with no tools and no knowledge of any search or result.
- **Facts stand on one page.** Exceptions: pages that replace older ones (the older one stays and still says the old thing; most do not say that they are replaced).
- **Prompts** are of two kinds. `far`: a word search must not find the page; the person says the purpose or the consequence, or has another word for the thing. `usual`: as somebody
  who works there would say it, in words many pages share. Never the title's wording or the words of the line that answers.
- **Check**: Claude Sonnet 5.5 got all pages of the project and the prompts of all kinds mixed, not the writer's page, and named the page or said that none has it or none is needed.
  Where the two differed it saw the pages in question once more and decided. A prompt that could as well mean another page, or that nobody could place, is out. A second page that answers as well is kept in `also` and counts as right.
- **Every answering line** (`evidence`) was compared with the page by program.
- **The draw** is by chance, with a fixed seed. No prompt was chosen or dropped for how a finder did on it.

What the layouts keep and lose, and which files are no pages, is at the top of `worlds.py`.

## Where it stands (open questions, 23 December 2026)

| Of 270 with an answer | first | among the first three | `far` | `usual` | wrong pages shown | outdated page shown | silent where that is right | tokens |
|---|---|---|---|---|---|---|---|---|
| plain word search (`words.py`) | 30.7% | 46.3% | 32.8% | 58.5% | 2.52 | 20.4% | 0 of 60 | 100 |
| the outside tester's hook, tuned here as they did | 37.4% | 52.2% | 36.7% | 66.2% | 2.23 | 16.7% | 30 of 60 | 106 |
| the same with no floor | 40.0% | 56.7% | 40.6% | 71.1% | 2.41 | 17.8% | 0 of 60 | 125 |
| `crag_find::pages` (crag-find's example `pages`), the best page quoted | 50.7% | 73.7% | 59.4% | 86.6% | 2.13 | 5.9% | 34 of 60 | 337 |
| crag itself, through its prompt hook (`crag.py`) | 50.7% | 73.7% | 59.4% | 86.6% | 2.13 | 5.9% | 34 of 60 | 347 |

- In all four layouts crag itself finds 196, 196, 195 and 200 of 270, as the example does. Built without the network it finds 164, and 18 of
  60 stay quiet. It takes 10 tokens more than the example, for the marks around the block.
- On their own notes that hook named the right page on 76% (82 of 108). This set is harder, so a share reached here is not one reached there: compare arms on the same questions.
- A model that read every page named the writer's page, and no other, on 638 of 694 candidates (92%). That is about the most a finder can do.
- A first batch of 35 prompts was all `far`: word search had the right page among three on 7. Half of the prompts are `usual` since then, because people do type like that. This was
  decided before any other search was run, and is the only change made after looking at a result.
