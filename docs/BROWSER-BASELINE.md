# Browser test baseline

## Historical sample

The sample covers 60 CI runs from [48950129778](https://github.com/pan2013e/meta-harness/actions/runs/48950129778) to [52459039949](https://github.com/pan2013e/meta-harness/actions/runs/52459039949), captured on 2026-12-29 before the first change. The workflow ran general tests in four shards (two on Ubuntu) and platform tests on every host with two workers.

For each run, list jobs with `filter=all`. Keep the first copy of each run ID, job name and start time because rerunning failed jobs copies earlier successful jobs into the new attempt. Count a browser failure only when the browser step fails. Exclude jobs that never reached the step and cancellations. Use elapsed time between the start and completion timestamps, excluding queue time.

### Median seconds per successful job

| System | Jobs | Web¹ | Format | Clippy | Rust tests | Browser install | Browser tests | Post steps | Remaining² | Total | Without browser work³ |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Ubuntu | 40 | 82 | 2 | 31 | 137 | 38 | 451.5 | 4 | 90 | 813.5 | 342 |
| macOS | 32 | 117 | 3 | 56 | 222 | 29 | 356.5 | 7.5 | 93.5 | 934 | 534.5 |
| Windows | 31 | 99 | 4 | 81 | 402 | 27 | 381 | 11 | 54 | 1,102 | 668 |

1. Web includes npm ci, typecheck, unit tests and build.
2. Remaining time includes runner setup, toolchains, other checks and platform-specific preparation. Medians are calculated independently for each column.
3. Subtract install, browser startup probe and test steps from each job before taking the median. This estimates the time left after splitting the jobs. It does not predict cache hits or runner availability.

### Slow cases

The Playwright list reporter recorded 16,769 timed results. These are median successful durations across projects and systems for cases with at least ten observations. Distinct titles stay separate, even if a later commit renamed a test.

| Spec | Case | Successful observations | Seconds |
| --- | --- | ---: | ---: |
| background-work | sends one continuation when a legacy task has no completion update | 105 | 50.9 |
| background-work | ends an unconfirmed legacy wait after its one continuation | 105 | 50.5 |
| project-upstream | refreshes the Git menu from the remote without moving the checkout | 173 | 19.5 |
| project-upstream | refreshes the Git tab from the remote without moving the checkout | 33 | 18.9 |
| inbox | finds an exact blocker across projects and refreshes after a second device answers | 100 | 16.35 |

### Repeated tests

Group list results by head SHA, system, browser project, spec and full title. Of 707 groups observed twice, 700 passed both times and seven failed once. The other 25 failed test executions lack a second observation in this sample. In total 22 jobs failed during browser tests. Seven of those jobs passed on a later attempt. These selected reruns cannot estimate a population failure rate.

| Commit | System and desktop browser | Spec | Failure on first observation | Failed / observed |
| --- | --- | --- | --- | ---: |
| 5e65823 | Ubuntu Chromium | parallel-work | Balanced option missing | 1/2 |
| 167a6dd | macOS WebKit | project | preview iframe missing | 1/2 |
| 4c7518b | Windows Firefox | project-memory | no job recorded yet | 1/2 |
| 8c4ba5c | Windows Firefox | project | preview link missing after returning to chat | 1/2 |
| e1c4023 | macOS WebKit | harness-conversations | composer menu missing | 1/2 |
| e1c4023 | Windows WebKit | scheduled-jobs | New job button missing | 1/2 |
| 2d599c2 | Windows Firefox | workspace | Mermaid diagram missing | 1/2 |

## Fixed-commit sample

The first attempts of [52459039949](https://github.com/pan2013e/meta-harness/actions/runs/52459039949/attempts/1), [52465059036](https://github.com/pan2013e/meta-harness/actions/runs/52465059036) and [52465899844](https://github.com/pan2013e/meta-harness/actions/runs/52465899844) used head `155f475`. The first is also in the historical sample. The other two are independent workflow dispatches on an unchanged branch. No failed job was retried for this experiment.

| System | Job seconds in run order | Browser test seconds | Seconds without browser work | Timed results |
| --- | --- | --- | --- | --- |
| Ubuntu | 974, 986, 1,025 | 619, 642, 677 | 311, 307, 307 | 257 × 3 |
| macOS | 754 (failed), 1,013, 900 | 370, 504, 476 | 365, 471, 390 | 120 + 140 + 140 |
| Windows | 1,336, 1,508, 1,578 | 627, 679, 735 | 679, 799, 814 | 139 × 3 |

Of 536 distinct system/project/test combinations with timed results, the Quiet handoff on macOS desktop WebKit failed 1/3 times. The other 515 combinations observed three times had zero failures. The 20 macOS platform cases ran twice and all passed both times. The failed shard stopped the first job before those cases ran. The subsequent macOS rerun never acquired a runner and is excluded.

The workflow shards cases across systems. Its existing mobile editor and Windows Firefox accessibility skips are excluded from the timed results. These measurements cannot establish a full-suite streak. Windows would still take a median 799 seconds after simply moving browser work out of the job. Measure the web and Rust stages separately against the 720-second target.

## A question moves during a click

The [Ubuntu trace](https://github.com/pan2013e/meta-harness/actions/runs/52368784357/job/161979446816) shows the strategy label intercepting the pointer. In the [macOS trace](https://github.com/pan2013e/meta-harness/actions/runs/52459039949/job/162283188051), a peer reply appears below the question and the highlighted option remains unselected. Neither trace establishes an intersection observer dismissal.

The regression tests in `parallel-work.spec.ts` fill the transcript, hold a peer behind a file gate, press the trigger or the option, release the peer and wait for completion before releasing the pointer. On Windows before the fix both tests failed on desktop Chromium and WebKit. Without enough content to scroll, both clicks succeeded. On WebKit a focus-only fix still lost the trigger when mousedown returned focus to the pane. The trigger moved from y=445.6 to y=300.1 between press and release.

## Initial split runs

The [first full matrix](https://github.com/pan2013e/meta-harness/actions/runs/52474530296) and [next full matrix](https://github.com/pan2013e/meta-harness/actions/runs/52477180243) used Playwright 1.66.1. On shard zero the browser restore and installation steps went from 44 to 27 seconds on Ubuntu and from 26 to 13 seconds on Windows. Linux still installs system packages. Fixture builds took 107 then 39 seconds on Ubuntu and 217 then 73 seconds on Windows. Each OS built the fixture once and shared it across six shards.

Neither run qualifies for the streak. The first exposed overlapping refreshes after reverting a rename on Windows. Two responses showed zero changed files, but a third request superseded both and the view still showed the old name. The next run exposed a moving approval button in a scheduled job card. Keep the duration data separate from the reliability count.

## Windows concurrency trial

The [Quick open trace](https://github.com/pan2013e/meta-harness/actions/runs/52535844475/job/162543058217) shows a 16.8-second click on the session tab before Firefox reached the editor. Other Firefox cases in the same interval slowed down too. In [another run](https://github.com/pan2013e/meta-harness/actions/runs/52536599817/job/162548267138) Android Chromium showed only one active agent when two were expected.

On Windows, run the same locally built offline fixture with `--project=desktop-firefox --project=android-chromium` and `--grep "opens workspace files from the tree|saves and reopens a one-off job|a peer reply cannot move a job approval|can reverse a fast-forwarded change|peeks at each live agent|opens skill actions directly"`. Use two workers first and one second.

| Workers | Passed | Median case | Longest case | Wall time |
| ---: | ---: | ---: | ---: | ---: |
| 2 | 12/12 | 11.85 s | 20.5 s | 92 s |
| 1 | 12/12 | 7.55 s | 13.0 s | 109 s |

This single comparison cannot separate cache warming from contention or establish failure rates. It motivates a Windows-only CI trial with the original cases, assertions, deadlines and shard counts. Evaluate both reliability and the slowest job against the roadmap targets. Neither sample counts toward qualification.

In the [first hosted trial](https://github.com/pan2013e/meta-harness/actions/runs/52542949677) both Windows shards passed in 13m32s and 11m57s. The Rust job took 12m29s. GitHub cancelled macOS preparation before assigning a runner. The next measurement splits the same Windows inventory into three shards in regular runs and nine in full runs. The other host plans are unchanged.

The [three-shard run](https://github.com/pan2013e/meta-harness/actions/runs/52547048824) took 10m03s, 8m02s and 8m36s for the Windows browser jobs. Rust took 8m54s. The second shard failed when Firefox sent the current file fingerprint to Discard and received a workspace-busy response (HTTP 409). The timings are useful for sizing shards. This run does not qualify for the streak.

## Windows dependency cache

The next sample covers regular PR checks on five different commits. All five Windows jobs in each run passed on the first attempt. Elapsed seconds include setup and post-job steps. The last column reports the dependency cache restored by the Rust job.

| Run | Slowest browser shard | Slowest Windows job | Rust cache |
| --- | ---: | ---: | --- |
| [52561537672](https://github.com/pan2013e/meta-harness/actions/runs/52561537672) | 567 | 912 | Miss |
| [52561749755](https://github.com/pan2013e/meta-harness/actions/runs/52561749755) | 610 | 610 | Hit |
| [52563074153](https://github.com/pan2013e/meta-harness/actions/runs/52563074153) | 549 | 790 | Miss |
| [52565959429](https://github.com/pan2013e/meta-harness/actions/runs/52565959429) | 602 | 796 | Miss |
| [52566752179](https://github.com/pan2013e/meta-harness/actions/runs/52566752179) | 688 | 688 | Miss |
| Median | 602 | 790 | |

In run 52561537672 the preparation job uploaded 510,820,707 bytes of Rust cache before the Rust job started. The two cache keys differed only in the job name. Windows now asks for the preparation cache in both jobs, keeping the action's platform, compiler and dependency checks. Measure the effect in CI. These regular runs cannot establish a full-suite streak or a cross-platform median.

In [run 52571879793](https://github.com/pan2013e/meta-harness/actions/runs/52571879793/job/162668865152) the Rust job restored the 487 MB preparation cache. The test profile built in 104 seconds. The slowest Windows job took 513 seconds. One run cannot establish the size of the improvement.

## Ubuntu browser dependencies

In [run 52568115952](https://github.com/pan2013e/meta-harness/actions/runs/52568115952) all 521 cases passed on Windows and on Ubuntu. GitHub never assigned a macOS runner for preparation. The slowest Windows job took 847 seconds. [Ubuntu shard three](https://github.com/pan2013e/meta-harness/actions/runs/52568115952/job/162655433327) took 1,615 seconds. It downloaded 140 MB of Ubuntu packages in 22 minutes and 7 seconds at 106 kB/s. Its 88 tests took 4.1 minutes. The other five Ubuntu shards installed dependencies in 38 to 42 seconds each.

On hosted Ubuntu runners, preparation downloads the missing packages identified by Playwright. Each browser shard verifies the archives against its own updated Ubuntu index before the normal Playwright install and startup probe. The archive artifact belongs to that run only. Newer package candidates still come from apt. Compare preparation and dependency installation times together.
