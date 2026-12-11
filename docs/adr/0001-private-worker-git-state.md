# Verify worker commits before advancing session branches

A worker can finish a commit while its new objects are still private. Updating a shared ref at that point would leave other Git readers unable to resolve the commit. Container workers with writable local linked checkouts therefore use private refs, an index, and object storage. The broker verifies a successful turn's snapshot, imports the accepted objects, and advances the expected session ref only if its previous value still matches.

The broker constructs a new pack from verified HEAD, index entries, and recovery roots in a repository with broker-owned configuration. It checks the pack strictly before import. A shallow fetch of unrelated history can remain incomplete in the live worker view without affecting the sealed commit.

Interrupted work remains available for explicit recovery. When a clean executor turn switches to another local branch, the broker preserves it in a recovery branch before restoring the managed worktree. A lossless restore completes with a warning. Commits on the managed ref still use the normal journal and integration policy. The user can explicitly integrate the recovery branch or leave it separate. If publication fails, the broker reports the surviving Git state and saves a durable ref when it can safely preserve the work. Post-merge checks report results. A background service can continue running, but later changes to its private Git state do not independently advance a session branch. Files in the checkout remain live. SSH commands run under the remote account and follow the host's permissions.

The broker checks the turn and cancellation state before accepting publication. After acceptance it can finish Git I/O or leave recovery records while other turns receive cancellation. Both publication and interrupted recovery verify the expected direct ref under a prepared Git transaction while installing the index and recording completion. If the ref has moved, recovery stops.

Private and sealed views retain the repository's `info/exclude` rules. If those rules change during the turn, retry after reviewing the exclusions. GitHub-enabled views can expose a conventional HTTPS origin when its effective destination is unambiguous. They do not copy branch tracking or arbitrary repository configuration.

The worker Git wrapper retains the private repository environment for managed targets and removes its repository-specific variables for resolved external targets. The PR tool rebases an explicit change in a broker-owned view and publishes through the active GitHub grant. The managed branch remains on the worker’s original commit until normal publication.

Port preview attribution may read a listening process’s verified private HEAD while that stage exists. Dirty checks use a temporary view with broker-owned configuration so opening a preview cannot run the repository’s Git filters or filesystem monitor.
