# Volteia launch TODO

Updated 2026-12-31. Evidence and the current checkpoint are in [state.json](state.json).

## Gate 00 — baseline (in progress)

- [x] Record revisions, build identity, local changes, toolchain and capacity.
- [x] Keep the Windows AppContainer refusal guard; verify all three sandbox requests fail before profile creation.
- [x] Refuse unsupported Windows sandbox requests from `ServoBuilder` before global initialization, in both process modes (fork `e3d56f99d`, `artifacts/windows-builder-guard-test.json`, `artifacts/windows-builder-guard-shell.json`).
- [x] Exercise brokered dedicated and shared worker startup, error paths, timeout and cleanup.
- [x] Reproduce the production `UnprivilegedContent` IPC channel failure in AppContainer (`0x80070005`); do not claim renderer containment.
- [x] Locate and focus a named text input through AccessKit, type through Servo keyboard events, submit to a local HTTP listener and verify the response without page script.
- [x] Rebuild and rerun text entry after exposing disabled/read-only state; verify those states from the AccessKit tree. Probe exit 0; see `artifacts/windows-text-entry-receipt.json`.
- [x] Commit the native text-entry and accessibility mapping changes separately. Volteia `e748edf24`; Servo `fd2666fea`.
- [x] Expose native HTML buttons as named AccessKit buttons, activate one by semantic reference, verify disabled state, URL, and page text. Probe exit 0 in 2.641s; see `artifacts/windows-native-button.json`.
- [x] Run a whole single-process Servo instance in AppContainer, activate a named link, check URL and text, then confirm shutdown and profile cleanup. Volteia `eec059aa3`, Servo `606dfd2fb`; `artifacts/windows-engine-receipt.json`.
- [x] Check disabled-button and stale-link navigation for 500 ms, then verify enabled controls. Three modes passed the stale-link check. See `artifacts/windows-control-check.json` and `artifacts/windows-stale-modes.json` (Volteia `92b6311`, `6111063`).
- [x] Repeat stale-reference, native focus, keyboard entry, exact form submission and enabled/disabled button checks with Servo-provided local responses. Normal and restricted single-process children exited 0; profiles cleaned up. Loopback HTTP and multiprocess IPC denial controls remained unchanged. See `artifacts/windows-offline-form.json`.
- [ ] Confirm same-host form behavior on a clean Windows install; current run used the development engine and an isolated temporary target directory.
- [x] Reject an approval during same-URL reload and after a view switch in the pinned native fixture. Verify both destinations separately (`be03a02`, `artifacts/native-approval-reload-after.json`).
- [x] Reconcile app and fork capabilities, source hashes and binary identities in `artifacts/gate-00-capabilities.json`.
- [x] Verify every pixel on the first page and after navigation in both control and AppContainer children. Software readback only (`8fb15ed`, `artifacts/windows-software-paint-builder.json`).
- [x] Verify two software frames in the parent using the inherited reply pipe. Both token modes passed. Four malformed replies were rejected, one by the 5 s watchdog (`3026aca`, `artifacts/windows-frame-handoff.json`, `artifacts/windows-frame-controls.json`).
- [x] Transfer two 1280x720 RGBA frames over a 64 KiB pipe in both token modes. Reject partial disconnects and stalls under one five-second deadline (`2fa0db0`, `artifacts/windows-viewport-transfer.json`, `artifacts/windows-viewport-controls.json`).
- [x] Verify live frame acknowledgements, missing and replayed replies, and cancellation when the parent stops reading. Both token modes passed (`ec33f59`, `artifacts/windows-frame-ack-candidate.json`, `artifacts/windows-frame-ack-regression.json`, `artifacts/windows-frame-ack-controls.json`).
- [x] Bound Windows one-shot IPC acceptance and report early child exits to the WebView. Both direct tests and all 12 worker cases passed (Servo `54fd0d4d5`, Volteia `d7e18d3`, `artifacts/windows-bootstrap-notify-run.json`).
- [x] Bound acceptance and the initial payload send under one Windows deadline. All 15 worker cases passed, including a 256 KiB preference, receiver drop and stalled receiver notification at 30.777 s (Servo `607ec6780`, Volteia `e82edf8`, `artifacts/windows-bootstrap-payload-run.json`).
- [x] Pass read-only Servo preferences to a whole-engine child. Both token modes verified installed settings and native navigation; truncated and trailing data rejected (Volteia `1fd8a14`, `artifacts/windows-preferences-engine.json`).
- [x] Verify broker-owned Servo namespace request/reply channels over inherited pipes. Two outstanding replies retrieved in reverse order, cancelled ID rejected, fresh worker pipeline `(5,1)` in both token modes (Volteia `e4e172f`, `artifacts/windows-typed-channels-typed-channels.json`).
- [x] Bound the typed installer reply wait at 250 ms. A queued late namespace could not be reused after timeout (Volteia `978107e`, `artifacts/windows-typed-late-after.json`).
- [x] Drain two typed replies on disconnect and reject both old IDs on replacement. Normal and AppContainer children passed (Volteia `6d621b9`, `artifacts/windows-typed-disconnect-after.json`).
- [x] Close Windows namespace reply channels after allocation. Dedicated and shared workers passed 3/3 disconnect checks and all 15 suite cases (Servo `92aa0b807`, Volteia `a21963a`, `artifacts/windows-worker-reply-after.json`).
- [x] Report content startup failures by stage. The ordinary child reached send and AppContainer failed at channel creation. Both missing and invalid parent CLI checks exited 1 without panic (Servo `4f8ce633c`, Volteia `c83c6b3`, `artifacts/windows-content-entry-after.json`).
- [x] Verify mapped options and preferences in the running single-process engine and compare icon bytes in both token modes. All eight expected results passed (Volteia `a7a3d6f`, `artifacts/windows-startup-map-after.json`).
- [x] Bound the first Windows content read when the parent stays silent. The child reported a timeout at 30.003 s. All 15 worker cases passed (Servo `6ce81be03`, Volteia `ceae482`, `artifacts/windows-silent-parent-after.json`).
- [x] Include the x64 runtime DLL imported by the shell and form probe. Both staged import checks passed on the development host (Servo 4d4169d84, Volteia a2351ba, artifacts/windows-crt-staged.json).
- [x] Wake Crossbeam Select from a parent-owned process handle in the pipe fixture. All six ordinary and AppContainer child exits arrived, and 300 cancellation checks passed (Volteia 0523a86, artifacts/windows-process-wait-verified-0.json).
- [ ] Resolve multiprocess renderer startup: typed IPC still fails with `0x80070005` after the single-process shutdown fix.
- [ ] Continue the ten-working-day Windows containment feasibility assessment. The production refusal stays in place.

## Launch gates

- [ ] 01 Make Servo operational: clean Windows package; lifecycle, crash recovery, networking, TLS, storage, layout, media, Google Search and YouTube.
- [ ] 02 Integrate the fork: pin one fork revision and repeat standalone workflows through Volteia.
- [ ] 03 Protect users: prove renderer containment, profile/site isolation, IPC and crash isolation. Current AppContainer channel denial blocks this gate.
- [ ] 04 Qualify native controls: complete read, locate, fill, select, activate, keyboard, scroll, wait and tabs; verify stale targets, action approvals, frames and failure paths.
- [ ] 05 Prove compatibility: freeze 100 sites / 300 workflows; achieve 95% per declared mode and pass all mandatory workflows.
- [ ] 06 Measure speed and RAM against Chrome and Brave on identical workloads; meet the documented latency, frame-rate, memory and JS criteria.
  - [ ] Optional GPU-less Linux experiment: compare VROOOM with Lavapipe on identical Servo WebGPU workloads. Verify the active adapter, pixels, CPU time, p95 latency and process-tree memory. Keep Windows WebRender and containment qualification separate.
- [ ] 07 Verify everyday browsing with AI off, including state preservation, downloads, media, suspension and recovery.
- [ ] 08 Prove reliability with 100 deterministic workflows and 10,000 generated action/state sequences; resolve data loss and stale-action failures.
- [ ] 09 Private alpha: 10 external testers, no developer intervention, consented diagnostics only.
- [ ] 10 Capped public beta: resolve alpha blockers and report session-based crash and task-success rates.
- [ ] 11 Stable launch: qualify the exact signed package, install/update/rollback/uninstall, notices, provenance and downloaded artifact. Publish under the standing release authorization once all gates pass.
