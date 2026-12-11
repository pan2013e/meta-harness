# Verify worker commits before advancing session branches

A worker can finish a commit while its new objects are still private. Updating a shared ref at that point would leave other Git readers unable to resolve the commit. Container workers with writable local linked checkouts therefore use private refs, an index, and object storage. The broker verifies a successful turn's snapshot, imports the accepted objects, and advances the expected session ref only if its previous value still matches.

Interrupted work remains available for explicit recovery. When a clean executor turn switches to another local branch, the broker preserves it in a recovery branch before restoring the managed worktree. The user can then explicitly integrate the recovery branch or leave it separate. Post-merge checks report results. A background service can continue running, but later changes to its private Git state do not independently advance a session branch. Files in the checkout remain live. SSH commands run under the remote account and follow the host's permissions.

The broker checks the turn and cancellation state before accepting publication. After acceptance it can finish Git I/O or leave recovery records while other turns receive cancellation. Both publication and interrupted recovery verify the expected direct ref under a prepared Git transaction while installing the index and recording completion. If the ref has moved, recovery stops.

Private and sealed views retain the repository's `info/exclude` rules. If those rules change during the turn, retry after reviewing the exclusions. GitHub-enabled views can expose a conventional HTTPS origin when its effective destination is unambiguous. They do not copy branch tracking or arbitrary repository configuration.
