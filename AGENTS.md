# Isobench — Agent Instructions

## 1. Project authority

- The project owner (`Dojikami`) has final decision authority.
- Nova provides architecture, design and engineering review.
- Astra is responsible for implementation and qualification.
- Neon provides independent expert assessment.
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
- Commit and tag completed work according to the assignment.

## 6. Delivery and accountability

- Implement the approved milestone or assignment without unnecessary scope expansion.
- Test proportionately, including relevant failure and recovery scenarios.
- Report defects, limitations, uncertainties and architectural concerns explicitly.
- Support qualification claims with evidence.
- Pause for review at the designated completion checkpoint.

## 7. Delegation

- Use sub-agents at your discretion when independent parallel work would materially improve implementation quality or efficiency.
- Prefer delegation for codebase exploration, defect investigation, test development, independent code review and evidence analysis.
- Select models and reasoning effort proportionately to task complexity and risk. Prefer Luna for routine, well-defined tasks and Astra for work requiring substantial engineering judgment.
- Retain responsibility for architectural decisions, integration, implementation consistency and final qualification.