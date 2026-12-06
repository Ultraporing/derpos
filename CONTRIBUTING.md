# Branches and merging

- `master` (the main branch): stable milestones only. `development` is merged into it
  when a milestone is stable and the owner agrees.
- `development`: integration branch; every other branch starts here. It always builds and passes the tests.
- `feature/<name>`, `fix/<name>`, `docs/<name>`: one topic each, branched from `development`.

Workflow:
1. `git switch -c feature/<name> development`
2. Small commits that build; only files that belong to the topic.
3. Test: `kernel\build.bat`, then `python -I tools/regress.py build-rs <empty dir> [image]`
   plus the feature's own tests.
4. `git push -u origin feature/<name>` (GitHub Actions does not run for topic branches: the local
   `tools/regress.py` run in step 3 is the test, so it must pass before anyone pushes, agents included)
5. `git switch development`, `git merge --no-ff feature/<name>`, test again, push. The CI runs on
   `development` and `master` only, so a merge is the one moment the runners start.
6. Delete the merged branch.

Published history is never rewritten (no force push).

Parallel work (people or agents): each works in a separate copy or `git worktree`.
Shared files (`main.rs`, `files.rs`, `shell.rs`, `ROADMAP.md`) are wired up at merge time.

- README.md, ROADMAP.md and docs/ are updated on every feature branch, before it is merged.
