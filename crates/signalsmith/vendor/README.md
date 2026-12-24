Unchanged copies of [Signalsmith Stretch](https://github.com/Signalsmith-Audio/signalsmith-stretch)
and [Signalsmith Linear](https://github.com/Signalsmith-Audio/linear), headers
only, as the crate `signalsmith-stretch` 0.1.3 carries them. MIT licence, see
the licence files here.

That crate is not used itself: it gives no way to set the seed of the random
phases, so no two renders were the same, and it needs libclang to build.
