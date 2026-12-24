# Timing grid in the player

**Why.** Judging a loop by ear needs its timing: where the beats are, how many bars it has, how long it lasts. It is also the base for playing samples at a project BPM later (separate design).

**Approved by the owner on 2026-12-23**: BPM from the name, else from the length; ÷2 / ×2 remembered; grid 1/1 to 1/64 with Auto; snap that can be turned off; length for every sample; seconds for one-shots; 4/4, file starts on beat one.

## Approaches
1. Grid from the detected BPM: no new logic, but within 0.5 BPM for only 10% of the loops whose name states a BPM, so lines drift off the beats.
2. **Chosen: name first, then length in whole bars.** Exact when named; otherwise the grid always ends on a bar line.
3. A better beat tracker: could find off-grid starts, but means re-analyzing the library and is still only an estimate.

## The BPM of a loop (first rule that applies)
Measured on about 62,000 loops, against the 20,000 with "BPM" in the file name.

| Source | Rule | Measured |
| --- | --- | --- |
| `you` | the owner's ÷2 / ×2 choice | |
| `name` | a number of 40 to 250 next to "bpm" in the file name | reference |
| `name` | otherwise a lone number of 60 to 200 in the file name that makes the loop 1, 2, 4, 8, 16 or 32 bars long within 1%; ignored if two different numbers fit | 99.5% right |
| `folder` | "bpm" number in the nearest folder name that has one | 99.7% right |
| `length` | of the tempos from 70 up to 180 that give 1, 2, 4, 8, 16 or 32 bars, the one closest to 125 on a log scale | 77% right |

Only loops get a BPM. No rule applies, or no length: no BPM.

## What the player shows
- `3.69 s · 2 bars · 130 BPM (from name)` with ÷2 and ×2, and Reset after a change. Source labels: from name, from folder, from length, set by you.
- Grid menu: Auto, 1/1, 1/2, 1/4, 1/8, 1/16, 1/32, 1/64 (note values). Auto is the finest with lines at least 12 px apart. Lines that would be under 4 px apart are drawn at the next coarser value. Bar lines strongest, then beats, then the rest; bars are numbered where there is room.
- Snap (on by default): a click plays from the nearest line of the chosen grid, never from the very end.
- Without a BPM: a time scale in seconds, no snap, grid controls disabled.
- Grid choice and Snap are kept between starts.

## In the list
The BPM column, sorting by BPM and the BPM filter use the BPM the player shows, ÷2 / ×2 choices included, for the path of each row (approved 2026-12-24). It counts as shown, with one decimal: 130.0043 is 130, and matches 130 to 130. Samples without a BPM are listed last and match no BPM range. The detected BPM stays stored for the analysis, but the app does not show it.

The rules run inside the listing's query, and nothing derived is stored. After a choice the list is loaded again only when it is sorted or filtered by BPM; the player keeps its sample.

## Not in this change
No stretching, pitching, looping, other time signatures, or moving the first beat.
