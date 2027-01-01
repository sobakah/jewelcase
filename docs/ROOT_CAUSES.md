# Root causes still to fix

Work orders for a Claude session in this repository. A review on 2027-01-01 looked for commits that work around a problem instead of fixing its cause. Delete a section in the commit that settles it, and this file with the last one.

**All of this was found by reading the code.** Nothing was reproduced, and no tests were run. For each section:

1. Check that the code is still as described.
2. Show the problem with a failing test.
3. Agree the plan with the owner before building, with the alternatives named here and any better one.

Section 1 matters most and concerns Jewelcase Mobile too. Sections 2 to 4 need the owner's decision first.

## 1. The artists of a play are stored as one text and guessed apart again

- **Cause:** `play_log.artist` is one text, such as "RM, eAeon". The statistics split it (`track_artist_names_keeping`) and ask `known_artist_names` which names stay whole ("Earth, Wind & Fire"). Yet the single names were known: Spotify gives a list, and so do tags with several ARTIST values.
- **Worked around in:**
  - 609f82c keeps Spotify's artists after disconnecting, only because their names are needed for the guess.
  - bb77847 stores the first artist by itself (`first_artist`), a half step.
  - 814f3fe cuts an album's credit to its first name.
  - 687703e reads several ARTIST values and joins them with ", ", so the library loses the list as well.
- **Proposed fix:** store the list.
  - `play_log` and `stream_track` get a column with all artists, separated by `char(31)` as `track.genres` is. `StreamInfo` carries the list.
  - `track` keeps the separate ARTIST values where the file has several. `build_artists` uses them instead of splitting.
  - The joined text stays for display.
  - The statistics use the list and split only where there is none.
- **Decide with the owner:** what happens to old plays.
  - Go on guessing for them. This is simple, but the names must then be kept for good.
  - Split them once, in the update, with the names known at that time. Afterwards nothing needs guessing, and a wrong split stays.
- **A file with one joined ARTIST text** still has to be split. That part of the guess stays.
- **The sync file:** `plays` has only `artist` and `albumArtist`, while the songs in `playlists` already have `artists` as a list. Add `artists` to `plays` in the same way, as an optional field. The format's only description is Jewelcase Mobile's `docs/SYNC.md`; the work order there is section 1 of its `docs/ROOT_CAUSES.md`. Agree the field before either app writes it, and check that the released versions of both ignore a field they don't know.
- **Done when:** these are counted right, with the table `spotify_artist` empty: a streamed "Earth, Wind & Fire", a streamed "Tyler, The Creator" with a guest, a file with two ARTIST values, and a play from the phone.

## 2. "Read again" overwrites the time that recognises a moved file

- **Cause:** migrations 002, 034 and 041 set `track.mtime = -1` so that every file is read again. `find_moves` needs that time to recognise a renamed file.
- **Worked around in:** 53d5a33 (`READ_AGAIN`): name and size decide instead, if only one file fits. Otherwise the song still loses its history and its place in playlists, unless the analysis made a fingerprint.
- **Proposed fix:** a column of its own that says "read again", which the scan clears once it has read the file. The time stays.
- **When:** together with the next migration that has to read all files again, not before. Released migrations stay as they are, so `READ_AGAIN` is still needed for updates from versions before 041.
- **Done when:** a test marks two files of the same name and size, renames their folders before the scan, and both keep their history.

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
