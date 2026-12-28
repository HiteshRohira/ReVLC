# Agent guidelines

## Public vs. local separation (strict)

This is a **public open-source repository**. Never commit personal, local-only,
or internal operational information to tracked files, commit messages, or PR
descriptions. When in doubt, leave it out of the repo.

Never commit:

- **Keys, tokens, secrets, or service IDs:** API keys, analytics/PostHog keys
  or project IDs, signing keys, local key file paths, Vercel/cloud project or
  team IDs, webhook URLs, or credentials of any kind. Always inject service
  keys at build or deploy time via CI/hosting secrets and environment
  variables, defaulting to empty in source.
- **Internal dashboards, analytics queries, or maintainer stats scripts:** No
  PostHog/analytics setup guides, SQL/HogQL dashboard queries, or download
  counting scripts. Public docs may only explain what anonymous data the app
  collects and how users turn it off.
- **Personal machine info, paths, or environments:** No local usernames or home
  paths (`/Users/...`, `C:\Users\...`), personal hardware specs or benchmark
  logs, local IPs/Tailscale/SSH hosts, remote environment IDs, or references to
  personal machines.
- **Personal agent workflows, playbooks, or scratch plans:** No QA/audit
  playbooks tied to specific agents or tools, no T3/orchestrator tool names or
  project UUIDs, no model names or token-saving notes, and no agent-generated
  implementation plans or audit dumps.

Put any local-only instructions, personal workflows, playbooks, or scratch
notes in gitignored paths (`AGENTS.local.md`, `docs/local/`, or outside the
repository).

## Testing and analytics

Whenever you launch or test the app locally, keep analytics off: set
`"analytics": false` in `settings.json` before the first launch
(`python3 -I scripts/qa/appdata.py seed <run dir>` does this after a backup),
and never set `REVLC_ANALYTICS_SEND`.

Prefer automated tests while building (see [docs/testing.md](docs/testing.md)):
unit checks, browser UI tests, and engine tests.
