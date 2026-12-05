# Branches and merging

- `master`: stable releases. Changes arrive only from `uefi`, after the owner agrees.
- `uefi`: integration branch of the current rewrite. It always builds and passes the tests.
- `feature/<name>`, `fix/<name>`, `docs/<name>`: one topic each, branched from `uefi`.

Workflow:
1. `git switch -c feature/<name> uefi`
2. Small commits that build; only files that belong to the topic.
3. Test: `kernel\build.bat`, then `python -I tools/regress.py build-rs <empty dir> [image]`
   plus the feature's own tests.
4. `git push -u origin feature/<name>`
5. `git switch uefi`, `git merge --no-ff feature/<name>`, test again, push.
6. Delete the merged branch.

Published history is never rewritten (no force push).

Parallel work (people or agents): each works in a separate copy or `git worktree`.
Shared files (`main.rs`, `files.rs`, `shell.rs`, `ROADMAP.md`) are wired up at merge time.
