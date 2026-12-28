# Agent guidelines

## Public repo vs. maintainer-local boundary

This is a **public open-source repository**. Anything meant only for the project
owner's local development, testing, or operations (such as keys, service or
project IDs, local paths, machine specs, private analytics/dashboards, or
personal agent/QA workflows) should not be committed to tracked files, commit
messages, or PRs where other contributors or malicious agents could access or
abuse them.

- **Ask before committing borderline items:** If something might be
  maintainer-only or local-dev-specific, ask the project owner whether it
  belongs in the public GitHub repo instead of assuming.
- **Keep local-only material out of git:** Put personal instructions, scripts,
  or scratch notes in gitignored paths (`AGENTS.local.md`, `docs/local/`,
  `local-extensions/`) or outside the repo.
- **Inject service keys at build/deploy time:** Read keys and service endpoints
  from CI/hosting secrets and environment variables, defaulting to empty in
  source.

## Testing and analytics

Keep analytics off when launching the app locally: set `"analytics": false` in
`settings.json` before the first launch (`python3 -I scripts/qa/appdata.py seed
<run dir>` after a backup) and never set `REVLC_ANALYTICS_SEND`.

Prefer automated tests while building (see [docs/testing.md](docs/testing.md)).
