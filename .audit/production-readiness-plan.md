# Production readiness pass

This is the original audit checklist. The [review](../docs/production-readiness.md) records the findings and remaining limits. Use [Testing](../docs/testing.md) for current commands. The [decision log](production-readiness.tsv) preserves the evidence for this pass.

- [x] Read the Principles section of poteto-mode in full.
- [x] Phase A: Frame.
- [x] Phase B: Design the workflow.
- [x] Phase C: Run the loop.
- [x] Trace persistence and asset identity, reproduce critical failures with real files.
- [x] Trace exports, organization, config, caches, and CLI writes.
- [x] Trace app save, navigation, shutdown, and asynchronous state.
- [x] Inspect decoder boundaries, resource limits, and format compatibility.
- [x] Fix confirmed critical failures in independently verified units.
- [x] Phase D: Keep the audit trail.
- [x] Phase E: Verify and hand back.

The completion predicate is that every listed area has a source-backed verdict,
every confirmed critical failure has a regression test and fix or a release
blocker, and the final artifact records verification limits and persistent-format
decisions. No original photos or user settings are modified. No dependencies are
added. The initial audit left Git state unchanged. The user subsequently
authorized committing and pushing the verified changes to main.

Use high rigor for persistent data and writes. Partition read-only exploration
among three agents. The coordinator owns decoder review, integration, all source
changes, and independent verification. Agents write only isolated temporary
artifacts. Each critical hypothesis gets a failing real-file check before a fix,
then a focused passing check before advancing.

The throughput checkpoint is to start the baseline suite while the three audits
run, then prioritize reproducible data loss over breadth or cosmetic cleanup.
Use the existing reducer and real-file tests as the repeatable verification
tools. Avoid a general rewrite unless evidence requires a persistent-format
change. Keep one canonical decision log in this directory.
