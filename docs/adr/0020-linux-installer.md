# ADR 0020 — Verify and restore Linux installations

## Context

The installer treated a failed stable download as permission to try the
newest tag, which could be a pre-release. It also replaced the client before
checking that the daemon existed. A failed upgrade could leave a mixed pair.

## Decision

Keep the stable URL and require an explicit tag for other releases. Publish a
SHA-256 file beside each Linux tarball. The unversioned checksum alias retains
the versioned archive name so a client can check the architecture and expected
version without querying a second release API. A release change between
downloads can cause a digest mismatch. The user can retry.

Stage each file on its destination filesystem. Verify the archive, both
programs and their protocol versions before replacing any installed file.
Hold a lock on the binary directory while preparing, replacing and restoring
files. Hard links retain the original inodes. If a replacement fails or a
handled signal interrupts the sequence, restore replaced files in reverse
order. Keep a backup for manual recovery if its restore fails.

## Trade-offs

A common directory swap would replace unrelated files in a shared prefix.
Versioned directories behind a single symlink would change the existing
installation layout. Individual renames preserve that layout and allow a
running daemon to keep its original executable. Readers can observe the brief
interval between renames. Power loss and SIGKILL can prevent rollback.
The destination must support hard links for upgrades and directory locking.
Older releases remain available as direct downloads.
