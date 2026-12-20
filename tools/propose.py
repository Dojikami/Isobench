"""Read one proposal.input/1 on stdin and emit one data-only nomination.

Run in a separate, restricted environment. This example requires no controller,
filesystem access to an installation, service credentials or network access.
"""
import json
import sys


def sweep(view):
    order = view["strategy"]["settings"].get("order", view["space"])
    tried = {item["candidate"] for item in view["feedback"] if item["phase"] == "explore"}
    return next((x for x in order if x not in tried), order[0]), "First untested setting in sweep order"


def hits(view):
    # M2 search rule. Keep the earliest candidate on equal hit counts.
    scores = [item for item in view["feedback"] if item["phase"] == "explore"]
    if len({s["candidate"] for s in scores}) < len(view["space"]):
        return sweep(view)
    best = max(scores, key=lambda item: item["metrics"]["passes"])
    return best["candidate"], "Most search hits, first wins ties"


def propose(view):
    if view["schema"] != "proposal.input/1":
        raise ValueError("unsupported proposal view")
    choose = {"sweep": sweep, "hits": hits}[view["strategy"]["name"]]
    candidate, reason = choose(view)
    return dict(schema="search.propose/1", search=view["search"], offer=view["id"],
                candidate=candidate, reason=reason)


if __name__ == "__main__":
    print(json.dumps(propose(json.load(sys.stdin))))
