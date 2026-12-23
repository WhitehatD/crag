# The pages a prompt is about

A project's own notes, rules, docs and memories are Markdown files, whichever tool keeps them. How crag finds
the ones a prompt is about (`crag_find::pages`), what it costs, and what was tried for it. Measured on 23 December
2026 on the open questions of `bench/pages`: three invented projects with 460 pages, 270 prompts with an answer in
them, 60 that need no page. The sealed questions were not opened.

## How

1. **A page is read when it changes** (`Reader::entry`): its words, the word pieces the encoder of notes adds, and
   vectors of a second network, one for each 700 bytes under the page's title and one for each 300 bytes of its sentences alone.
2. **The entries of a project become one shelf** (`shelf`), a single run of bytes that holds all a prompt needs.
3. **A prompt is held against it** (`Shelf::find`): the spelling is put right by the project's own words, the network reads the
   prompt, and each page is weighed. At most three come back, each with how sure it is, or none.
4. **The best one is quoted** from the file as it is at that moment (`passages::hand_over`), under a sentence that says
   where the other pages are.

The second network is IBM's granite-embedding-107m-multilingual (Apache-2.0) cut down to 13.5 MB: 35,282 of its 250,002
vocabulary entries, and every weight in one of sixteen steps (`tools/encoder/vectors.py`). It knows English, German and Dutch.

## What it finds

A right page among the three shown, of 270:

| | right | right page first | quiet of 60 that need none | outdated page shown |
|---|---|---|---|---|
| plain word search | 125 (46.3%) | 30.7% | 0 | 20.4% |
| an outside tester's hook: words and vectors of a 2.3 GB model | 141 (52.2%) | 37.4% | 30 | 16.7% |
| **`pages`** | **199 (73.7%)** | 50.7% | 34 | 5.9% |
| `pages` built without the network | 164 (60.7%) | 44.4% | 18 | 5.9% |

Against the hook that is +21.5 points, 95% interval +16.3 to +27.0. With weights and floor set on two projects and used on the
third it is 196 of 270, and 34 of 60 quiet.

`Found::sure` is a chance and can be taken for one. With weights fitted on the other projects: where it said 0.60 on average the first
page was right on 59%, at 0.80 on 78%, at 0.39 on 39%, at 0.96 on 90%. It does not say whether the answer is written down at all: on prompts that no page
answers it says 0.59 in the middle.

## What each part is worth

One taken away at a time, weights fitted anew without the judged questions. Hits of 270 are coarse, so the change of the
mean log-likelihood of the right page is what decides. No floor here, so that the whole finds 201:

| Without | right | right page first | likelihood, 95% |
|---|---|---|---|
| nothing | 201 | 137 | |
| the network | 163 | 120 | -0.76 (-0.91 to -0.62) |
| its vectors of long passages | 190 | 132 | -0.23 (-0.30 to -0.15) |
| its vectors of a few sentences | 194 | 123 | -0.10 (-0.15 to -0.05) |
| replaced pages | 193 | 129 | -0.12 (-0.18 to -0.07) |
| spelling (measured before the vectors of sentences were there) | 186 of 193 | 119 | -0.11 (-0.19 to -0.04) |
| the number of a page's long passages, which counts against it | 193 | 135 | -0.09 (-0.13 to -0.05) |
| word pieces | 199 | 132 | -0.07 (-0.12 to -0.03) |
| words | 193 | 138 | -0.04 (-0.09 to -0.00) |

## What won nothing beside the rest, and is not here

- the prompts after which an agent opened a page, as words of the page or as vectors of it
- word pieces of a page's best part instead of all of it, or beside it; the page's words as one text without its labels
- a second way to put spelling right
- other cuts of the long passages: 150 to 1,500 bytes, under the title alone, with the path. Every sentence alone finds a little
  more than 300 bytes of them together, within chance, for four times the room
- vectors taken around the middle of their project, or less what a page is near to on average
- teaching the network further, on 238,000 public pairs of texts, how two large ones order them (snowflake-arctic-embed-m-v2.0 and
  bge-m3, 2.5 hours on 4 vCPU). It finds more of such pairs then, and no more of these pages: 201 as before, and 195 when it learns from the first one
  alone. Nearness also tells less well whether any page is meant: 20 and 19 of 60 prompts stay quiet instead of 34. The two large
  ones themselves, in its place and before the vectors of sentences were there, found 205 where it found 193
- a page's age, its links, its folder, what the session asked before
- text in quotation marks left out when it is decided whether to be quiet: 42 instead of 34 of 60 stay quiet, but a prompt that quotes an
  error message would be silenced too, and the set has none

## What it costs

x86-64, one core of a sandbox, the static program, a new process for each prompt as a hook is:

| | with the network | without |
|---|---|---|
| program, Linux x64 | 22,156,624 bytes | 8,577,200 bytes, 0.18 MB over the 8 MB of `footprint.md` |
| a prompt, all of it: shelf read, pages found, the best one read and quoted | 8.6 ms, 95th percentile 11.1 | 0.8 ms, 1.4 |
| the same in a project of 3,680 pages | 11.9 ms, 14.5 | not measured |
| a page, when it changes | 0.35 s of a processor | 0.06 s |
| kept for a page | about 6.5 KB, and 5 KB on the shelf | 3.3 KB, 2 KB |
| a project's shelf made anew, 225 pages; 3,680 pages | 25 ms; 265 ms | 17 ms |
| memory of a prompt, at most | 11 MB; 17 MB with 3,680 pages | 11 MB |

- All of a shelf is read for each prompt. With the vectors of sentences 3,680 pages would take 18.4 ms at the 95th percentile, so projects of
  more than 1,500 pages do without them and find what they found before: 190 of the 270.
- The pages never make the notes wait: they are looked for after them.

## What is not known

- **The figures are kind to what was built.** Every choice was made on these 270 prompts. Only the weights and the floor were also tried on a
  project they were not set on.
- In the set the newer page is always the right one. Somebody who asks how a thing used to be gets the newer page.
- Of 49 pages that are replaced 36 are seen, and one is taken for replaced that is not. This needs to know which page is newer:
  after a fresh checkout every file is equally old, so the date has to come from git or from the page.
- Without the network a floor hardly works: 18 of 60 stay quiet.
- Most prompts still missed say another word for the thing ("credential" for "key"), or are in another language than the page.
