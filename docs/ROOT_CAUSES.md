# Root causes still to fix

Work orders for a Claude session in this repository. A review on 2027-01-01 looked for commits that work around a problem instead of fixing its cause. Delete a section in the commit that settles it, and this file with the last one.

**All of this was found by reading the code.** Nothing was reproduced, and no tests were run. For each section:

1. Check that the code is still as described.
2. Show the problem with a failing test.
3. Agree the plan with the owner before building, with the alternatives named here and any better one.

## 3. Spotify songs that were only looked at are stored

- **Cause:** opening a Spotify album gives each song a row in `stream_track`, as the pages and the player know a song only by its id.
- **Worked around in:** 60a5bb8. `forget_unused_streams` clears the unused rows at the next start.
- **Proposed fix:** store a song when it is queued or played. Until then the page keeps it in memory, known by its URI.
- **Weigh it with the owner:** this changes how pages refer to songs, and the clean-up works. Leaving it is a fair answer. If so, delete this section and say why in the commit.

## 4. Spotify playlist entries without a URI are dropped

- **Cause:** an entry Spotify gives without a URI isn't stored, but the places sent back to Spotify are counted over the stored ones.
- **So far:** only noted (c781e85, `CONCEPT.md` §14). In such a playlist a song that is moved or added can land one place off on Spotify.
- **Proposed fix:** store such an entry with its place, and decide with the owner whether the list shows it. Translating places only when sending would also do, if the gaps are stored.
- **Done when:** a test with a removed song in the middle moves a later one, and the request has Spotify's place. The note in `CONCEPT.md` goes.
