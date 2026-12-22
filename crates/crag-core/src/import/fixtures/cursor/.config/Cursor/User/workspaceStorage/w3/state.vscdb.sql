CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
INSERT INTO ItemTable VALUES ('composer.composerData','{"allComposers":[{"composerId":"ce753d6f-0160-498f-8970-5f836dae8dcb"}]}');
