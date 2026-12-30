# Break-Glass Merge Runbook

Use the shared steps below for a normal squash merge or an approval waiver.
Read the [merge policy](../../CONTRIBUTING.md#merge-requirements) before a delegated merge.

## Before You Start

- Install Git 2.38 or later.
- Install `gh`.
- Install Node.js 24.15.0 or later with npm.
- Authenticate `gh` with access to merge the PR.
- For an approval waiver, use an existing repository admin account.
- Use Bash on Linux or macOS.
- On Windows, use PowerShell 7 or Git Bash.
- Use a clean checkout with the PR's repository as `origin`.
- Choose a private snapshot path outside the repository.
- Replace the quoted placeholders in the commands.

## Permission Boundary

Use the delegated approval waiver only with the independent verdict and the primary agent's countersign.
In an emergency, use the approval waiver only when no eligible reviewer is available.
Use either waiver only to satisfy the single missing approval.

## Review One Snapshot

Save one PR snapshot in Bash.

```bash
gh pr view '<PR number>' --repo '<owner>/<repo>' \
  --json number,state,baseRefName,headRefName,headRefOid,isCrossRepository,isDraft,autoMergeRequest,reviewDecision,mergeable,mergeStateStatus,statusCheckRollup,body \
  --jq '[.]' > '<private snapshot path>'
```

In PowerShell 7, use this command to save the snapshot.

```powershell
gh pr view '<PR number>' --repo '<owner>/<repo>' --json number,state,baseRefName,headRefName,headRefOid,isCrossRepository,isDraft,autoMergeRequest,reviewDecision,mergeable,mergeStateStatus,statusCheckRollup,body --jq '[.]' | Set-Content -LiteralPath '<private snapshot path>' -Encoding utf8NoBOM
```

Read the saved snapshot summary without another GitHub request.

```bash
npm run pr:summary -- --input '<private snapshot path>' --json
```

Use the snapshot and effective rules to make the merge decision.
Confirm that the PR is open, ready for review, and targets `main`.
For a delegated merge, confirm that the head branch is in this repository.
Confirm that GitHub has no merge queue entry or auto-merge request for the PR.
Require `mergeable` to be `MERGEABLE`.
Resolve requests for changes and outstanding review conversations.
Confirm that the PR has a complete **Beginner UX / First-Time User Path** section.

Read the effective rules for `main`.

```bash
gh api 'repos/<owner>/<repo>/rules/branches/main' --paginate
gh api 'repos/<owner>/<repo>/rulesets?includes_parents=true' --paginate
```

Before an approval waiver, read the details of the applicable rulesets.

```bash
gh api 'repos/<owner>/<repo>/rulesets/<ruleset ID>'
gh api 'repos/<owner>/<repo>/branches/main/protection'
```

Use the self link for any inherited ruleset.
Confirm that the PR and CI rules apply without bypass for the acting admin.
Confirm that `main-review` grants the admin bypass through a PR only.
Include any classic branch protection in this evaluation.
A verified `Branch not protected` 404 is expected if the repository uses rulesets alone.
Stop on a permission error or an unknown result.
Before a waiver, stop if another rule requires action or adds a review requirement.

Match every required check to its latest `SUCCESS` result for `headRefOid`.
If the rule specifies a GitHub App, match the check to that app.
Stop for missing or incomplete required results.
For a delegated merge or waiver, resolve the latest failed or canceled advisory results.

Fetch the commits in scope.

```bash
git fetch origin main 'refs/pull/<PR number>/head'
git rev-parse origin/main
```

Use the full `headRefOid` as the reviewed head.
Use the full `origin/main` SHA as the reviewed base.
Calculate the expected merge tree.

```bash
git merge-tree --write-tree '<reviewed base SHA>' '<reviewed full SHA>'
```

If the merge tree command fails, stop.
Use the reviewed base and expected tree to calculate the patch ID.

```bash
git diff --binary '<reviewed base SHA>' '<expected merge tree>' | git patch-id --stable
```

If the base or head changes, repeat the affected validation against the new revisions.
For a delegated merge, get a current verdict and countersign before merging.
Update the recorded revisions and patch evidence.

## Merge The Reviewed Head

GitHub can delete the remote source branch automatically at merge.
Before merge, confirm that any source branch GitHub can delete belongs to the authorized work.
Confirm that the branch has no open dependent PRs.
If no local ref points to the reviewed head, create a local recovery branch.

```bash
git branch '<recovery branch>' '<reviewed full SHA>'
```

For an approval waiver, post the [decision record](#record-the-decision) before merge.
Immediately before merge, verify that the base still matches the reviewed base.

```bash
git ls-remote origin refs/heads/main
```

When GitHub shows approval, use the normal squash command.

```bash
gh pr merge '<PR number>' --repo '<owner>/<repo>' --squash --match-head-commit '<reviewed full SHA>'
```

If the single approval is the only blocker and the waiver applies, run this command manually.

```bash
gh pr merge '<PR number>' --repo '<owner>/<repo>' --squash --admin --match-head-commit '<reviewed full SHA>'
```

Keep `--admin` out of reusable automation.
Keep approval waivers and delegated merges out of auto-merge.
The head guard rejects a changed head.
The base can move between the last read and the merge.

After merge, confirm that GitHub reports `MERGED` into `main` for the reviewed head.

```bash
gh pr view '<PR number>' --repo '<owner>/<repo>' --json state,baseRefName,headRefOid,mergeCommit
git fetch origin main
git merge-base --is-ancestor '<squash commit SHA>' origin/main
git show -s --format='%P %T' '<squash commit SHA>'
```

The ancestry command must succeed.
The last command must show the reviewed base as the sole parent and the expected merge tree.

After an approval waiver, find the GitHub rule suite with the squash commit as `after_sha`.

```bash
gh api 'repos/<owner>/<repo>/rulesets/rule-suites?ref=refs%2Fheads%2Fmain'
gh api 'repos/<owner>/<repo>/rulesets/rule-suites/<suite ID>?include_metadata=true'
```

Require a suite result of `bypass`.
Confirm that every `required_status_checks` evaluation reports `pass`.
Confirm that the only failed evaluation is the missing approval in `main-review`.
Record the suite ID, applicable ruleset IDs, and evaluation results in the integration audit.
If evidence is missing or a result differs, report it on the PR.
Keep recovery refs in that case.
Post the [integration audit](#record-the-decision) before manual cleanup.
After a successful audit, remove only clean, owned worktrees and owned branches for the merged PR.
If a source branch still exists, confirm that it still points to the reviewed head before removal.

## Record The Decision

For a delegated merge, post the independent verdict and the primary agent's countersign on the PR.
For an emergency waiver, record why no eligible reviewer was available.
For either waiver, record that only the approval is waived.

Before a waiver, record the PR, target branch, full base and head SHAs, patch ID, and expected merge tree.
Link to the successful required checks for that head.
Record any skipped or neutral advisory checks.

After merge, post the squash commit, actual parent and tree, and the integration result on the PR.
Keep private details out of public comments.
Use a local file for the comment text.

```bash
gh pr comment '<PR number>' --repo '<owner>/<repo>' --body-file '<audit comment path>'
```
