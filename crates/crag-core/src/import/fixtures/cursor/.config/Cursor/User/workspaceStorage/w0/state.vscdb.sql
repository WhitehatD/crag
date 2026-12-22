CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
INSERT INTO ItemTable VALUES ('composer.composerData','{"allComposers":[{"composerId":"17718930-4679-45b5-86c7-34ba90e1813d"}]}');
