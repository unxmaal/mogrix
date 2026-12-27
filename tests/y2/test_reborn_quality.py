"""What our code may add to the code-quality counts of Y2Linux and Reborn.

Y2Linux's image build counts unwraps, unsafe blocks and the like in the tree our
rules make. The file it reads for our share may name nothing but our own code.
"""

import json
from pathlib import Path

import yaml

RULES = Path(__file__).parents[2] / "targets" / "y2" / "reborn"
PLACE = "tools/code-quality-extra.json"


def test_the_allowance_names_only_what_our_rules_touch():
    rules = yaml.safe_load((RULES / "transform.yaml").read_text())
    added = {a["to"]: RULES / a["from"] for a in rules["add_files"]}
    assert PLACE in added, "our rules add no code-quality allowance"
    ours = [*added, *(r["file"] for r in rules["text_replacements"])]
    crates = {"reborn/" + place.split("/")[1] for place in ours if place.startswith(("app/", "crates/"))}
    counts = json.loads(added[PLACE].read_text())
    for metric, places in counts.items():
        for place, count in places.items():
            assert isinstance(count, int) and count > 0, (metric, place)
            path = place.removeprefix("Y2Reborn/")
            if path == place:
                assert place in crates, (metric, place)
            else:
                assert any(path == o or path.startswith(o + "/") for o in ours), (metric, place)
