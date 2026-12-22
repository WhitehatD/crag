CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
INSERT INTO ItemTable VALUES ('composer.composerData','{"allComposers":[{"composerId":"911f850f-2d72-4ba6-8937-f73f3ad402e3"}]}');
