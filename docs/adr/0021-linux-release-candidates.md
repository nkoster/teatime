# ADR 0021 — Review Linux packages before publication

## Context

A new numeric tag previously gave the platform workflow permission to publish
a stable release as soon as both builds passed. That path left the joint
decision implicit. Separate audit and fuzz runs could cover different commits.
Rebuilding a reviewed commit at tag time can also change the packaged bytes.

## Decision

Keep repository permissions read-only in CI. A manual platform run calls the
existing fuzz and audit workflows at the same revision and collects both Linux
builds after all checks pass. Keep the two input directories separate, check
each builder's commit, architecture, versions and file hashes, then bundle the
six versioned files with a manifest. Identify a candidate by commit, workflow
run, attempt and manifest digest. A numeric version can have several candidates.

The [publication procedure](../packaging.md#publishing) records joint approval
of one candidate. A local staging step binds its manifest to the annotated tag
and derives the installer aliases from the reviewed files. Only the maintainer
creates a draft and publishes it. A tag push has no publication authority.

## Trade-offs

A protected deployment environment could automate promotion but would depend
on repository settings and a write-enabled workflow. Manual promotion keeps
release credentials outside CI and requires the maintainer to preserve the
bundle and check the remote tag. Approval is a human decision. The manifest
detects changes relative to a trusted digest and provides no independent
signature or protection against a compromised builder. Keep the run logs and
the approved digest outside the downloaded artifact.

The workflow targets GitHub.com. Its [same-repository workflow references](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#jobsjob_iduses)
use `$/` to select the calling commit. GitHub Enterprise Server lacks this
syntax and actionlint 1.7.12 flags both calls. The older `./` form resolves
to the same commit for reusable workflows.
