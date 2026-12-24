# Quantize design

Approved by the owner on 2026-12-24.

**Why:** Stretch and Re-pitch change the speed of a whole sample, so a hit that
is early or late stays so. Quantize moves the hits onto the grid, so that a
loose loop locks in with the song.

## What the owner gets

- `Quantize [on]  To [1/16]  Strength [100%]` in the player. Off by default.
- **To:** 1/4, 1/8, 1/16, 1/32, and 1/8 and 1/16 triplets. Independent of the
  grid that is drawn, whose Auto depends on the width of the window.
- **Strength:** 25, 50, 75 or 100% of the way to the line.
- Marks on the waveform show the hits that were found.
- When several hits want one line, the strongest gets it; the others keep their
  place around it.
- Works with Original, Re-pitch and Stretch, also with Project BPM off. What is
  heard is what is dragged: a new WAV in `BeatCache Loops`. The owner's files
  are never changed.

## Approaches

1. **Move the hits and stretch the sound between them (chosen).** No gaps;
   suits bass and melodies too. The sound between hits can change slightly.
2. Cut at each hit and move the pieces. Drums stay untouched, but longer sounds
   get gaps or audible cuts.

## Limits

Needs a BPM, starts on beat one, shorter than 30 s (longer ones play and drag
as without Quantize, and the player says so). No moving of single hits by hand.
Soft sounds may show wrong hits.

## Builder's calls

- Quantize runs at the sample's own speed, before Re-pitch or Stretch, so all
  modes share it.
- The sound around a hit is copied unchanged. Length is made up between hits by
  short crossfaded splices where the sound is most alike, not by Signalsmith
  Stretch, whose 120 ms blocks would smear the hits.
- A hit within 3 ms of its line stays: that is the accuracy of finding it. So a
  tight loop comes out unchanged.
- A soft attack takes some milliseconds. It is on time when any part of it, from
  its start until it is nearly at full level, is on the line.
- When a late first hit moves to the start, the end of the loop fades into the
  sound that was cut off, so that repeating it does not click.
- A hit more than 40% of the way to the next line belongs to a finer pattern,
  such as sixteenths under a 1/8 grid. It keeps its place between the others.
- Between two hits the length changes at most to half or double.
