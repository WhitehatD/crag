"""OmniMemEval's LongMemEval answer prompt and judge, loaded verbatim from a
checkout of MemTensor/OmniMemEval (scripts/utils/prompts.py @ ff13e4a), so
crag's context can be answered and graded the way their leaderboard is."""
import ast
import os

SRC = os.getenv("OMNI_PROMPTS", "")


def load(path=SRC):
    tree = ast.parse(open(path, encoding="utf-8").read())
    want = {"LME_ANSWER_PROMPT", "JUDGE_PROMPT", "JUDGE_SYSTEM_PROMPT"}
    got = {}
    for node in tree.body:
        if isinstance(node, ast.Assign) and isinstance(node.targets[0], ast.Name) and node.targets[0].id in want:
            got[node.targets[0].id] = ast.literal_eval(node.value)
    return got["LME_ANSWER_PROMPT"], got["JUDGE_SYSTEM_PROMPT"] + "\n\n" + got["JUDGE_PROMPT"]
