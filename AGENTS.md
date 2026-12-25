When the user asks for an audit or QA pass, follow docs/audit-playbook.md.

Whenever you launch or test the app, keep analytics off so agent runs don't reach PostHog: set `"analytics": false` in settings.json before the first launch (`python3 -I scripts/qa/appdata.py seed <run dir>` does this after a backup), and never set `REVLC_ANALYTICS_SEND`.

## Saving tokens on large work

For a request that covers several features or fixes:

- **One release branch, one PR.** One commit per feature; no PR per feature. Open the PR early as a draft so CI checks every push.
- **Automated tests only while building** (docs/testing.md). No computer-use testing or audit per feature or fix. Audit once, on the finished release PR, then merge and tag.
- **One code review only at the end**, before the audit. Recheck once, and only for serious bugs.
- **Fix in one batch with fresh agents.** Collect review findings, bugs from both platforms and small extras first. Give a new agent the short list; don't send fixes back to an agent with a long history.
- **Wake the orchestrator less.** Start the agents, then wait for all of them. No check-ins or status reads in between.
