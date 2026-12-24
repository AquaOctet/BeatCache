# Loops at the project's BPM

**Why.** The owner wants to hear a loop at the tempo of the song before using it, and to drag exactly that into the DAW, with modes as in Ableton or Bitwig.

**Decided by the owner on 2026-12-24:** a project BPM with a switch; modes Original, Re-pitch and Stretch; built in that order, then quantizing; dragging gives what is heard, as a new WAV. The points marked "own call" were decided while writing this.

## Approaches
1. Change only the playback rate and drag the original: small, but the DAW gets something else than what was heard.
2. **Chosen: render the loop once and use the result for both.** Playing and dragging cannot differ, and Stretch and quantizing later only add another renderer.
3. Process live while playing: reacts at once to a new BPM, but needs a second, separate path for files.

## Part 1 (this change): project BPM, Original and Re-pitch, Loop
Controls in the player: `Project BPM [128] [on]`, `Original | Re-pitch`, `Loop`. All are kept between starts. 40 to 250 BPM, decimals allowed. Off, or Original: everything is as today.

- **Which samples:** loops with a BPM as the player shows it. One-shots and loops without a BPM play and drag as they are.
- **Half and double time** (own call): the speed is project BPM / loop BPM, times ½, 1 or 2, whichever is closest to 1. So a 174 loop in an 87 project plays at its own speed instead of an octave lower, and still fits the bars.
- **Rendering:** good resampling (rubato), stereo stays stereo. A loop that is whole bars long within 1% comes out exactly that many bars long at the project BPM, to the sample, so it repeats without drifting.
- **Player:** says what it does, for example `130 → 128 BPM`. Waveform, grid, snap and seeking stay as they are; the playhead moves at the speed heard. A new BPM or mode applies to what is playing, from the same musical position.
- **Loop** repeats the sample without a gap, in every mode, also from a position in the middle. One-shots do not repeat (own call).
- **Dragging:** the DAW gets a 32-bit float WAV at the original's sample rate, named like `Break 130bpm [128 BPM].wav`. Mixed selections give rendered loops and original one-shots together. At most 200 rendered files in one drag (own call); beyond that nothing is dragged and the app says why.
- **Where the files go** (own call): `BeatCache Loops` in the user's music folder, which is created if it is missing. Some DAWs keep using a dragged file where it lies, so the app never deletes or changes one there. The same loop at the same BPM uses the same file again. Scanning skips this folder.
- Originals are only read.

## Later parts
2. Stretch, built on 2026-12-24: same length change, pitch kept.
   - Signalsmith Stretch (MIT) for every kind of sound. Compared on nine loops at 80 to 130% speed: hits within 4 ms of their place and 1 dB of their level, exact lengths, over 100 times faster than playing. Bungee sounded the same by the numbers and is harder to build; `timestretch` rounds the tempo, up to 20 ms off per loop; Rubber Band is GPL. Shorter blocks were a little sharper on drums and clearly worse on melodies, and putting the original attacks back changed nothing worth having.
   - Files are named `Break 130bpm stretched [128 BPM].wav`.
3. Quantize: finds the hits and moves them onto the grid.
4. Starting a new loop on the next bar of the one that is playing.
