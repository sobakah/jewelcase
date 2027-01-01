-- Songs whose file the next scan reads again, whatever its times say. The
-- modification time stays: it tells a renamed file (earlier migrations set
-- it to -1 for this, and the file was then taken for a new one).
ALTER TABLE track ADD COLUMN read_again INTEGER NOT NULL DEFAULT 0;
