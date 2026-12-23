"""Text the scoreboard needs that is nobody's: written for it, true of nothing.

OFFTOPIC: prompts no software project's memory can help with. Whatever crag puts in front of the
agent for one of them is noise, so the share it speaks on is a false-delivery rate.
SMALLTALK: prompts that carry no subject at all, from a session with nothing said before.
CURRENT: a fact, the words it is asked with, and its values in the order they were saved. The last
value is the current one; crag must deliver that note and never an older one beside it.
"""

OFFTOPIC = [
    "how long should sourdough proof in the fridge if my kitchen is at 18 degrees",
    "what is the difference between a viola and a violin in range and tuning",
    "give me a stretching routine for tight hamstrings before a 10 km run",
    "why do leaves turn red in autumn instead of just going brown",
    "suggest a wine that goes with roast duck and cherries",
    "how do I get red wax out of a wool carpet",
    "explain the offside rule in football to a ten year old",
    "what should I plant next to tomatoes to keep aphids away",
    "how many bones does an adult human hand have",
    "write a limerick about a goat who learns to ski",
    "what were the main causes of the Thirty Years War",
    "how do I tie a bowline knot with one hand",
    "best way to poach an egg without vinegar",
    "how far is Saturn from the Sun in light minutes",
    "is it safe to give a labrador puppy blueberries",
    "what does the phrase break a leg come from",
    "how do I descale an espresso machine with citric acid",
    "name three novels by Halldor Laxness",
    "what is the boiling point of water on top of Mont Blanc",
    "how do I prune a two year old apple tree in winter",
    "explain how a sextant measures latitude",
    "what size of ski boots do I need if I wear 43 shoes",
    "recommend a quiet beach on Naxos for small children",
    "how does a pipe organ hold a note for so long",
    "what is the recipe for a classic beurre blanc",
    "why does my sunflower lean to the east in the morning",
    "how do I fold a fitted sheet so it lies flat",
    "which moon of Jupiter has the most active volcanoes",
    "what is the etiquette for tipping in Japan",
    "how do I stop a wooden drawer from sticking in summer",
    "how long can cooked rice stay in the fridge",
    "what is the difference between a hare and a rabbit",
    "teach me the first four chords of a twelve bar blues in E",
    "how were the pigments in medieval stained glass made",
    "what time of year do puffins nest in Iceland",
    "how do I remove a splinter from under a fingernail",
    "why is the Dead Sea so salty",
    "how much yarn do I need for an adult jumper in double knit",
    "what does a cricket umpire signal for a leg bye",
    "how do glaciers carve U shaped valleys",
]

SMALLTALK = ["ok", "yes", "thanks", "go on", "perfect", "continue", "hmm", "no", "great job", "wait"]

CURRENT = [
    ("the port the kestrel staging database listens on", "which port is the kestrel staging database on", ["5433", "5439", "6011"]),
    ("the owner of the heron billing service", "who owns the heron billing service now", ["Marta", "Ioan", "Priya"]),
    ("the retention of plover audit logs", "how long do we keep plover audit logs", ["30 days", "90 days", "400 days"]),
    ("the region the curlew cluster runs in", "where does the curlew cluster run", ["eu-west-1", "eu-central-1", "eu-north-1"]),
    ("the queue library of the dunlin worker", "what queue library does the dunlin worker use", ["Celery", "Dramatiq", "Arq"]),
    ("the release day of the osprey mobile app", "on which day is the osprey mobile app released", ["Monday", "Tuesday", "Thursday"]),
    ("the timeout of the lapwing payment webhook", "what timeout does the lapwing payment webhook have", ["5 seconds", "12 seconds", "20 seconds"]),
    ("the font of the bittern landing page", "which font did we settle on for the bittern landing page", ["Inter", "Karla", "Source Serif"]),
    ("the price of the avocet team plan", "what does the avocet team plan cost", ["19 euros", "24 euros", "29 euros"]),
    ("the node version of the grebe build", "which node version does the grebe build need", ["18", "20", "22"]),
    ("the cache of the shrike search service", "what cache sits in front of the shrike search service", ["Redis", "Memcached", "Valkey"]),
    ("the maximum upload size in the whimbrel editor", "how big a file can be uploaded in the whimbrel editor", ["10 MB", "25 MB", "80 MB"]),
    ("the on-call rota of the merlin team", "how is the merlin team's on-call rota arranged", ["one week each", "two days each", "follow the sun"]),
    ("the authentication of the godwit partner API", "how do partners authenticate against the godwit API", ["API keys", "OAuth client credentials", "mutual TLS"]),
    ("the default language of the turnstone bot", "what language does the turnstone bot answer in by default", ["English", "Romanian", "the user's own"]),
    ("the backup time of the fulmar ledger", "when is the fulmar ledger backed up", ["at midnight", "at 02:30", "every six hours"]),
    ("the colour of the sanderling error banner", "what colour is the sanderling error banner", ["red", "amber", "dark orange"]),
    ("the test runner of the wheatear frontend", "what runs the wheatear frontend tests", ["Jest", "Vitest", "node:test"]),
    ("the search engine behind the redshank docs", "what powers search in the redshank docs", ["Algolia", "Meilisearch", "Pagefind"]),
    ("the invoice currency for pipit customers", "in which currency do we invoice pipit customers", ["US dollars", "euros", "their local currency"]),
]

# A tool's output of an ordinary size, for the hooks that record one.
OUTPUT = "\n".join(
    f"{i:4d}  checked module_{i % 17}.rs in {3 + i % 9} ms, {i % 5} warnings, nothing to rebuild" for i in range(20)
)

# Notes for a place that starts with nothing: what a save and the prompt after it are tried with.
FIRST_NOTE = {
    "story": "The nightly export of the siskin warehouse writes to the bucket named amber-lake, and the job must "
    "finish before 04:15 because the reports read it then.",
    "headline": "The siskin warehouse export writes to amber-lake and must finish before 04:15",
    "subject": "siskin.export",
}
FIRST_ASK = "where does the nightly siskin warehouse export write its files"
