CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
INSERT INTO ItemTable VALUES ('composer.composerData','{"allComposers":[{"composerId":"b752d9a3-9e54-4b25-8187-96ca976f17d2"}]}');
