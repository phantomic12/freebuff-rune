# Upstream submission

Fork and branch, open and green:

| | |
|---|---|
| Fork | `phantomic12/freebuff` (GitHub, via `gh repo fork`) |
| Branch | `docs/desktop-shell-contract` — rebased on upstream `main`, 4 commits |
| Head | `7aa062e` (re-read against `0.0.206`) |
| Issue | **<https://github.com/CodebuffAI/freebuff/issues/1685>** (open, `type:feature` `area:desktop`) |
| PR | **<https://github.com/CodebuffAI/freebuff/pull/1686>** (open, `MERGEABLE`, `check` green) |
| Prototype | **<https://github.com/phantomic12/freebuff-rune>** (public, Apache-2.0) |
| File | `docs/desktop-shell-contract.md` (~250 lines, four commits) |
| Local clone | `upstream-freebuff/` — `origin` = upstream, `fork` = ours (sparse + blobless) |

## The outcome this can have

`CONTRIBUTING.md` in the upstream repo says the public repo is an export and **PRs are not merged
there**: an accepted PR is *ported by hand into the private source tree* and returns in the next
export. So "merged" is not a button on this PR — the goal is a maintainer deciding the page is worth
porting, and the PR then closing as ported. That changes what to optimise for:

- the diff should be one thing, reviewable, and explain itself (a port is done by hand);
- it must stay inside `docs/`, since scope checks block anything touching `web/`,
  `packages/internal|billing|bignquery/` and friends;
- it must not go stale after review feedback — the triage rules close those;
- precision is worth more than scope: a maintainer has to be able to spot-check a claim in seconds.

The shell itself is a different track: product-direction changes are closed unilaterally, so the
Rust port stays in this repository and the issue asks the direction question. Nothing about it needs
to be merged upstream for it to be real.

## State as of this revision

- `check` (PR hygiene: title, description, scope) green; `mergeable: true`.
- One maintainer comment (2026-11-18) asked for provenance and for the doc not to presume the
  direction. Both answered; the reply is committed in `pr/05-reply-to-review.md` and posted.
- 2026-11-29: the page was re-read against `0.0.206` (the install had moved twice) and three missing
  gates plus the hot-bundle path were added. Comment posted:
  <https://github.com/CodebuffAI/freebuff/pull/1686#issuecomment-7251311086>
  It ends with the one question still open from the review: keep the constants, or trim the page to
  shape only.
- `pr/02b-docs-shape-only.md` is that trim, written and ready: if the answer is "trim", replace
  `docs/desktop-shell-contract.md` with it and push — one commit, no new facts.

## If the page is accepted

Two greps per claim, no build (the block is in the doc itself):

```bash
npx @electron/asar extract "<install>/resources/app.asar" app
grep -n "READY_LINE_BUDGET_MS\|HEALTH_BUDGET_MS" app/electron/orchestrator-startup.cjs
grep -n "PROFILE_BUSY_EXIT\|invalid launch id\|LAUNCH_TOKEN_HEADER" \
  "<install>/resources/orchestrator/orchestrator.js"
cat "<install>/resources/orchestrator/build-info.json"
```

Only `docs/` is touched. If the fork is ever re-created:

```bash
cd upstream-freebuff
git remote add fork https://github.com/phantomic12/freebuff.git
git fetch origin main && git rebase origin/main
git push -u fork docs/desktop-shell-contract
```
