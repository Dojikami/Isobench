# Isobench — Agent Instructions

## 1. Project authority

- The Project Owner (`Dojikami`) approves scope, decides acceptance, controls merges and authorizes releases.
- The Implementation Agent delivers the change, tests it, provides qualification evidence and resolves findings.
- The Reviewer Agent assesses the design, implementation and evidence against the acceptance criteria.
- When required, an Independent Reviewer Agent checks the candidate separately from the implementer and initial reviewer.
- Approved milestone instructions take precedence over individual review recommendations.

## 2. Project documentation

The authoritative project documentation resides in the `Isobench` folder of the AI Lab Obsidian vault.

- Access Obsidian exclusively through the configured AI Lab MCP connection.
- Direct filesystem access to the vault is prohibited, including discovery, reading and modification.
- If MCP access is unavailable, report the blocker. Do not circumvent the access boundary.
- Consult the relevant design, architecture and implementation principles before undertaking substantial work.
- Do not modify authoritative design documents without explicit approval.

## 3. Engineering principles

- Follow the approved vision, domain model, design and technical architecture.
- Exercise independent engineering judgment within the approved scope.
- Prefer simplicity, reuse and consolidation over additional implementation complexity.
- Material architectural departures require explicit approval.
- Keep experimental behavior outside the platform core.
- The agent harness remains under Isobench's control.
- Distinguish implemented capabilities from independently verified and operationally qualified capabilities.

## 4. Infrastructure and access

- Reuse established AI Lab infrastructure and qualified deployment procedures.
- Use the private reference implementation at the location provided by the project owner. Keep its local path private.
- Use the designated infrastructure for each assignment. Do not independently repurpose other lab systems.
- Do not expand infrastructure access, permissions or credentials without approval.
- If a required resource is unavailable, report the blocker rather than circumventing restrictions.

## 5. Repository and confidentiality

The public Isobench repository is `Dojikami/Isobench`.

- Keep private AI Lab configuration, credentials, infrastructure details and experimental evidence outside the public repository.
- Review changes for unintended disclosure before publication.
- Preserve historical tags, evidence and their original interpretation.
- Use only the identity authorized for your role. Never use owner credentials. Do not switch integrations to bypass a restriction.
- Agents must not push to `main`, force push (including with lease), delete branches, create, move or delete tags, change protections, merge PRs or publish releases.

## 6. Delivery and accountability

- Implement the approved milestone or assignment without unnecessary scope expansion.
- Test proportionately, including relevant failure and recovery scenarios.
- CI skips builds, lint and regression tests only for confirmed documentation-only PRs and pushes. Eligible paths are `README.md`, `CONTRIBUTING.md`, `SECURITY.md`, `AGENTS.md`, Markdown under `docs/` and `.github/ISSUE_TEMPLATE/`, and `.github/pull_request_template.md`. Review the text and links. Keep the PR coverage fields valid in case CI cannot confirm the diff.
- The implementation agent lists the affected Python tests and explains the risks they cover in the PR description. Use the exact IDs from unittest discovery. Include at least one runnable case per platform. Choose `full` before merging if the impact is broad or uncertain.
- The reviewer checks that the selection covers the current diff, including shared callers and relevant failure paths. Update the selection when the scope changes and review the new CI results. Other pushes to `main` and all manual runs use the full suite.
- Report defects, limitations, uncertainties and architectural concerns explicitly.
- Support qualification claims with evidence.
- As the implementer, push only to the assigned `develop/<work-item>` branch. Follow [CONTRIBUTING.md](CONTRIBUTING.md), open a draft PR against `main` and pause for review at the designated checkpoint.
- Reviewers report findings against the exact commit SHA. Never approve your own work or record acceptance on the owner's behalf.

## 7. Delegation

- Delegate when it materially improves quality or efficiency. Delegates inherit the same scope and access limits.
- Prefer delegation for codebase exploration, defect investigation, test development, independent code review and evidence analysis.
- Select models and reasoning effort proportionately to task complexity and risk.
- Retain responsibility for architectural decisions, integration, implementation consistency and final qualification.
