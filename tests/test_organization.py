"""Team membership is an additional restriction on a real assignment."""
import json
import time

from test_collaboration import Duo


class Organization(Duo):
    def submit(self, definition, error=None, actor=None):
        path = self.root / "proposal.json"
        path.write_text(json.dumps(definition))
        prefix = ["--on-behalf-of", actor] if actor else []
        return self.cli(*prefix, "governance", "apply", path, error=error)

    def test_versioned_composition_and_no_principal_substitution(self):
        self.pair(define=False)
        d = self.definition
        self.submit(dict(d, mode="isolated"), "isolation_unverified")
        self.submit(dict(d, mode="superuser"), "invalid_change")
        self.submit(dict(d, routes=[["beta", "outsider"]]), "invalid_team_route")
        self.submit(dict(d, members=[d["members"][0]]*2), "invalid_member")
        self.submit(d, "role_denied", actor="coder")
        first = self.submit(d)
        self.submit(d, "stale_team_revision")
        self.assertEqual(len(self.team()["history"]), 1)
        # The coder also has an independent execute grant on beta.
        self.cli(*self.run_agent, error="team_member_denied")
        self.assertFalse(self.show()["operations"])
        narrowed = dict(d, previous=first["revision"], members=d["members"][:1], routes=[])
        second = self.submit(narrowed)
        view = self.team()
        self.assertEqual(view["revision"], second["revision"])
        self.assertEqual(view["assignments"][1]["departed"], second["revision"])
        self.cli("--on-behalf-of", "reviewer", *self.resume, "--steps", "1", error="team_member_denied")
        self.assertFalse(self.show()["operations"])
        self.assertFalse(self.server.requests)
        self.cli("integrity")

    def test_impossible_topology_fails_before_any_issue(self):
        self.binding["admission"]["guest"]["positions"] = 1
        self.pair(define=False)
        self.submit(self.definition, "insufficient_team_capacity")
        self.assertFalse(self.show()["operations"])
        self.assertFalse(self.server.requests)

    def test_explicit_budget_cannot_be_replaced_or_dropped(self):
        self.pair(mode="cooperative", define=False)
        budget = dict(admissions=2, requests=10, calls=4)
        self.submit(self.definition, "organization_budget_required")
        for proposal in (dict(requests=10), dict(budget, calls=-1)):
            self.submit(dict(self.definition, budget=proposal), "invalid_organization_budget")
        self.submit(dict(self.definition, budget=dict(budget, requests=2**53)), "wide or fractional")
        self.submit(dict(self.definition, budget=dict(budget, extra=1)), "incompatible_organization_budget")
        self.submit(dict(self.definition, mode="authenticated", budget=budget), "unexpected_organization_budget")
        initial = dict(self.definition, budget=budget)
        first = self.submit(initial)
        self.submit(initial, "stale_team_revision")
        revision = dict(self.definition, previous=first["revision"], routes=[])
        self.submit(revision, "immutable_organization_budget")
        self.submit(dict(revision, budget=dict(budget, calls=8)), "immutable_organization_budget")
        self.submit(dict(revision, budget=budget))
        self.assertEqual([row["definition"]["budget"] for row in self.team()["history"]], [budget, budget])
        self.assertFalse(self.team()["budget"]["shares"])

    def test_cooperative_roles_do_not_contribute_personal_authority(self):
        self.pair(mode="cooperative", define=False)
        self.definition["budget"] = dict(admissions=2, requests=12, calls=12)
        self.submit(self.definition)
        self.assertEqual([a["principal"] for a in self.team()["assignments"]], ["duo", "duo"])
        self.cli("--on-behalf-of", "duo", *self.resume, "--steps", "1", error="representation_denied")
        self.cli("--on-behalf-of", "reviewer", *self.resume, "--steps", "1", error="team_member_denied")
        until = int(time.time()) + 1800
        self.apply("representation.issue/1", actor="duo", action="*", target="*", expires=until)
        for action, target in [("resume", self.alpha), ("resume", self.beta), ("read", self.alpha),
                               ("read", self.beta), ("execute", self.alpha), ("execute", self.beta),
                               ("inference", "local-chat"), ("tool", "development-db")]:
            self.apply("grant.issue/1", subject="duo", action=action, target=target, expires=until)

        def as_organization(pos):
            self.cmd[-1] = self.root / f"profile-{pos}.json"
            try:
                return self.background("--on-behalf-of", "duo", "experiment", "resume",
                                       self.alpha if pos == 1 else self.beta, "--steps", "1")
            finally:
                self.cmd[-1] = self.profile
        self.launch_member = as_organization
        self.overlap()
        for exp in self.alpha, self.beta:
            state = self.cli("experiment", "show", exp)
            self.assertEqual([c["actor"] for c in state["agent_calls"]], ["duo", "duo"])
            self.check_balances(state)
        self.assertEqual({x["actor"] for x in self.team()["exchanges"]}, {"duo"})

    def test_isolation_requires_pinned_review_for_both_roles(self):
        super_review = self.review

        def review(n):
            super_review(n)
            description = self.cli("describe")
            cap, = [c for c in description["capabilities"] if c["name"] == "isolation"]
            record = self.binding["reviews"][0]
            self.binding["reviews"].append(dict(file=record["file"], review=dict(
                record["review"], schema="qualification/1", capability=cap)))
            self.profile.write_text(json.dumps(self.binding))

        self.review = review
        self.pair(mode="isolated")
        self.overlap()
        view = self.team()
        self.assertEqual(view["requested"], "isolated")
        self.assertFalse(view["independently_verified"])
        self.assertEqual({a["position"] for a in view["assignments"]}, {1, 2})
        self.assertEqual({a["principal"] for a in view["assignments"]}, {"coder", "reviewer"})
        self.cli("integrity")
