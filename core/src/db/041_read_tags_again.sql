-- Read every file again at the next scan. Earlier versions kept only the
-- first of several artists, composers and release types, called some plain
-- lyrics synced and took empty pictures for covers; which songs that
-- touches can't be told from here.
UPDATE track SET mtime = -1;
