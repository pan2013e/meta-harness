# Verify worker commits before advancing session branches

A worker can finish a commit while its new objects are still private. Updating a shared ref at that point would leave other Git readers unable to resolve the commit. Container workers with writable local linked checkouts therefore use private refs, an index, and object storage. The broker verifies a successful turn's snapshot, imports the accepted objects, and advances the expected session ref only if its previous value still matches.

Interrupted work remains available for explicit recovery. Post-merge checks report results. A background service can continue running, but later changes to its private Git state do not independently advance a session branch. Files in the checkout remain live. SSH commands run under the remote account and follow the host's permissions.
