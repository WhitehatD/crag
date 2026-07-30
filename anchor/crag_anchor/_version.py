# GENERATED FILE — DO NOT EDIT BY HAND.
#
# crag is ONE product with ONE version. Anchor is a plane of crag, not an
# independently versioned package, so it has no version of its own to bump:
# this file is written from the root `package.json` version by
# `scripts/bump-version.js` and is the only place the number appears in the
# Python tree.
#
# Regenerate:  node scripts/bump-version.js <patch|minor|major|prerelease|X.Y.Z>
# Verified by: test/version-cohesion.test.js (drift from package.json = red CI)
#
# Two spellings of the same number, because two ecosystems disagree on syntax:
#   CRAG_VERSION -- semver, byte-identical to package.json. What humans and
#                   `crag-anchor --version` see.
#   __version__  -- PEP 440 normalization of the same value (1.0.0-alpha.1 ->
#                   1.0.0a1). What packaging metadata records. setuptools would
#                   normalize a semver prerelease anyway; doing it here keeps
#                   the installed metadata predictable instead of surprising.

CRAG_VERSION = "1.0.0-alpha.1"
__version__ = "1.0.0a1"
