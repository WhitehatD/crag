"""The three tests as lists of questions: the contexts crag handed over in the published runs, word for word, in the published answer
prompts, and the published judges' own prompts. Nothing of crag runs here.

A question's key: LongMemEval its id; BEAM conversation|dimension|number; LoCoMo chat|question|which time it was asked."""
import ast, collections, hashlib, json, os, random, re

HERE = os.path.dirname(os.path.abspath(__file__)).replace("\\", "/")
STANDARD = os.path.dirname(HERE)
STUDY = os.getenv("CRAG_STUDY") or os.path.expanduser("~/crag-study")   # the data and the published runs, read only
RUNS, DATA = STUDY + "/runs", STUDY + "/data"
OUT = HERE + "/out"
TESTS = ("lme", "beam", "locomo")
TOP = {"prompt": "final", "effort": "high", "contexts": "all-60", "sha256": "832603a230eed16c179293f03759220af722d98f521e886d98269353f5b75858"}   # the one setting of PLAN.md
JUDGED = {"lme": "gpt-4o-2024-08-06", "beam": "gpt-4o-mini-2024-07-18", "locomo": "gpt-4o-mini-2024-07-18"}


def rows(path):
    return [json.loads(l) for l in open(path, encoding="utf-8") if l.strip()] if os.path.exists(path) else []


def taken(file, *names):
    """Constants and functions of a published script, without running the script (it would want a key)."""
    tree, space = ast.parse(open(file, encoding="utf-8").read()), {"re": re, "json": json}
    for node in tree.body:
        named = node.name if isinstance(node, ast.FunctionDef) else node.targets[0].id if isinstance(node, ast.Assign) and isinstance(node.targets[0], ast.Name) else ""
        if named in names:
            exec(compile(ast.Module([node], []), file, "exec"), space)
    assert all(n in space for n in names), names
    return space


OMNI = taken(RUNS + "/omni_prompts_ff13e4a.py", "LME_ANSWER_PROMPT", "BEAM_ANSWER_PROMPT", "BEAM_RUBRIC_ITEM_JUDGE_PROMPT", "BEAM_EVENT_ORDERING_JUDGE_PROMPT")
OFFICIAL = taken(STANDARD + "/rejudge_official.py", "_CORE", "LME_PROMPTS", "MEM0_PROMPT")
LOCOMO_ANSWER = taken(STANDARD + "/locomo.py", "ANSWER")["ANSWER"]
CATEGORY = {1: "multi-hop", 2: "temporal", 3: "open-domain", 4: "single-hop"}


def meta():
    """What the big LongMemEval file says of each question, kept small."""
    path = OUT + "/lme_meta.json"
    if not os.path.exists(path):
        big = json.load(open(DATA + "/longmemeval_s_cleaned.json", encoding="utf-8"))
        json.dump({x["question_id"]: {"date": x["question_date"], "answer": str(x["answer"]), "type": x["question_type"], "question": x["question"]} for x in big}, open(path, "w", encoding="utf-8"))
    return json.load(open(path, encoding="utf-8"))


def questions(test, run="", blind=False):
    """{key: {"prompt", "gold", "kind", "group", "published": the published run's answer, ...}} in the order of the published run's file.
    `run`: another published run's answers with the same questions ("haiku"). `blind`: LongMemEval without the memory, for the check whether a model knows the answers already."""
    out = {}
    if test == "top":  # LongMemEval_S as PLAN.md settles it
        m, first = meta(), questions("lme")
        said = {n: open(f"{HERE}/prompts/{n}.txt", encoding="utf-8").read() for n in (TOP["prompt"], "question")}
        path = f"{OUT}/contexts/{TOP['contexts']}.jsonl"
        sha = hashlib.sha256(open(path, "rb").read()).hexdigest()
        assert sha == TOP["sha256"], f"{path} is not the file PLAN.md names: {sha}"
        for r in rows(path):
            k = r["question_id"]
            out[k] = {**first[k], "effort": TOP["effort"], "way": "split", "system": said[TOP["prompt"]].replace("{context}", r["context"].strip()).strip(),
                      "prompt": said["question"].replace("{question_date}", m[k]["date"]).replace("{question}", m[k]["question"]).strip()}
        assert set(out) == set(first)
        return out
    if test == "lme":
        m = meta()
        for r in rows(RUNS + ("/lme500.jsonl" if run else "/lme500_sonnet.jsonl")):
            k = r["question_id"]
            x = m[k]
            out[k] = {"gold": x["answer"], "kind": x["type"], "question": x["question"], "group": k, "day": x["date"][:10].replace("/", "-"), "published": r["omni"]["response"],
                      "prompt": None if run else OMNI["LME_ANSWER_PROMPT"].format(context="(no memories)" if blind else r["context"], question_date=x["date"], question=x["question"])}
    elif test == "beam":
        data = {(c["id"], q["dim"], q["i"]): q for c in json.load(open(DATA + "/beam/beam_100k.json", encoding="utf-8")) for q in c["questions"]}
        for r in rows(RUNS + ("/beam_100k.jsonl" if run else "/beam_100k_sonnet.jsonl")):
            q = data[r["conv"], r["dim"], r["i"]]
            out[f"{r['conv']}|{r['dim']}|{r['i']}"] = {"gold": q["answer"], "rubric": q["rubric"] or [f"LLM response should contain: {q['answer']}"], "kind": q["dim"], "question": q["question"], "group": r["conv"],
                                                       "published": r["response"], "prompt": None if run else OMNI["BEAM_ANSWER_PROMPT"].format(context=r["context"], question=q["question"])}
    else:
        data = {c["sample_id"]: c for c in json.load(open(DATA + "/locomo/locomo10.json", encoding="utf-8"))}
        golds, seen = collections.defaultdict(list), collections.Counter()
        for s, c in data.items():
            for qa in c["qa"]:
                if qa.get("category") in CATEGORY:
                    golds[s, qa["question"]].append(str(qa["answer"]))
        for r in rows(RUNS + ("/locomo_present_40_30.jsonl" if run else "/locomo_present_40_30_sonnet.jsonl")):
            s, q = r["sample_id"], r["question"]
            nth, conv = seen[s, q], data[s]["conversation"]
            seen[s, q] += 1
            out[f"{s}|{q}|{nth}"] = {"gold": golds[s, q][min(nth, len(golds[s, q]) - 1)], "kind": r["category"], "question": q, "group": s, "published": r["response"],
                                     "prompt": None if run else LOCOMO_ANSWER.format(a=conv["speaker_a"], b=conv["speaker_b"], memory=r["memory"], q=q)}
    return out


def official(test, run=""):
    """{key: the official grade (1 or 0; BEAM a part of a point)} of the published answers."""
    if test == "lme":
        return {r["question_id"]: int(r["omni"]["correct"]) for r in rows(RUNS + ("/lme500_official.jsonl" if run else "/lme500_sonnet_official.jsonl"))}
    if test == "beam":
        return {f"{r['conv']}|{r['dim']}|{r['i']}": r["nugget_omni"] for r in rows(RUNS + ("/beam_100k_omni.jsonl" if run else "/beam_100k_sonnet_omni.jsonl"))}
    return {f"{r['sample_id']}|{r['question']}|{r['nth']}": int(r["correct"]) for r in rows(RUNS + ("/locomo_official.jsonl" if run else "/locomo_present_40_30_sonnet_official.jsonl"))}


def looked_at(test):
    """The questions that may have been looked at: (those set aside for it, those seen before the list was made)."""
    d = json.load(open(STANDARD + "/looked-at.json", encoding="utf-8"))
    if test == "lme":
        return set(d["longmemeval_s"]), set(d["seen_before"]["longmemeval_s_wrong_on_2026_12_21"]) | set(d["read_later"]["longmemeval_s_wrong_with_opus_5_6_on_2026_12_23"])
    return set(d["locomo" if test == "locomo" else "beam_100k"]), set()


# ---- grading, with the published judges' own prompts and rules ----------------------------------

def judge_prompts(test, key, q, answer):
    """[(system prompt or "", the judge's question)] for one answer: one, or one for each fact in BEAM."""
    if test == "lme":
        kind = "abstention" if "_abs" in key else q["kind"]
        return [("", OFFICIAL["LME_PROMPTS"].get(kind, OFFICIAL["LME_PROMPTS"]["default"]).format(q["question"], q["gold"], answer))]
    if test == "locomo":
        return [("", OFFICIAL["MEM0_PROMPT"].format(question=q["question"], gold_answer=q["gold"], generated_answer=answer))]
    if q["kind"] == "event_ordering":
        listing = "\n".join(f"{i + 1}. {item}" for i, item in enumerate(q["rubric"]))
        return [("You are a precise and fair evaluation judge.", OMNI["BEAM_EVENT_ORDERING_JUDGE_PROMPT"].format(question=q["question"], reference_ordering=listing, response=answer))]
    return [("", OMNI["BEAM_RUBRIC_ITEM_JUDGE_PROMPT"].format(question=q["question"], rubric_item=item, response=answer)) for item in q["rubric"]]


def grade(test, q, replies):
    """The judge's words made a grade, by the published script's own rule."""
    if test == "lme":
        return int("yes" in replies[0].strip().lower())
    if test == "locomo":
        m = re.search(r"\{.*\}", replies[0], re.S)
        return int(bool(m) and json.loads(m.group(0)).get("label") == "CORRECT")
    left = list(replies)
    beam = taken(STANDARD + "/beam.py", "item_score", "kendall_tau_b", "grade")
    beam.update(llm=lambda *a, **k: left.pop(0), ORDER_JUDGE=OMNI["BEAM_EVENT_ORDERING_JUDGE_PROMPT"], ITEM_JUDGE=OMNI["BEAM_RUBRIC_ITEM_JUDGE_PROMPT"])
    return beam["grade"]({**q, "dim": q["kind"], "answer": q["gold"]}, "")


def sample(keys, n, seed):
    return random.Random(seed).sample(sorted(keys), n)


if __name__ == "__main__":  # what there is, and that it is what was published
    for t in TESTS:
        qs, off = questions(t), official(t)
        long = [len(q["prompt"]) for q in qs.values()]
        a, b = looked_at(t)
        free = [k for k, q in qs.items() if q["group"] not in a | b]
        print(f"{t}: {len(qs)} questions, prompt {sum(long) // len(long)} characters, longest {max(long)}, {sum(x > 31000 for x in long)} over 31,000; published {100 * sum(off.values()) / len(off):.1f}, "
              f"grades missing {len(set(qs) - set(off))}; untouched {len(free)}: {100 * sum(off[k] for k in free) / len(free):.1f}; NUL {sum(chr(0) in q['prompt'] for q in qs.values())}, "
              f"@ {sum(bool(re.search(r'(^|\s)@\S', q['prompt'])) for q in qs.values())}")
