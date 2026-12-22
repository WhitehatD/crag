CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
INSERT INTO ItemTable VALUES ('composer.composerData','{"allComposers":[{"composerId":"fc42a432-3251-41f8-8e8b-1d81fa09f36c"}]}');
