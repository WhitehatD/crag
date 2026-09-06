#!/usr/bin/env node
'use strict';

// This file IS the npm package's only logic. It contains none of crag's own
// behavior -- that all lives in the native binary postinstall downloaded to
// ../crag-bin/. This just execs it, passing argv and stdio straight
// through, and exits with whatever code the real binary exits with.

const path = require('path');
const fs = require('fs');
const { spawnSync } = require('child_process');

const bin = process.platform === 'win32' ? 'crag.exe' : 'crag';
const binPath = path.join(__dirname, '..', 'crag-bin', bin);

if (!fs.existsSync(binPath)) {
  console.error(
    `\n  crag binary not found at ${binPath}\n` +
      '  postinstall did not complete -- try: npm rebuild @whitehatd/crag\n'
  );
  process.exit(1);
}

const result = spawnSync(binPath, process.argv.slice(2), { stdio: 'inherit' });
if (result.error) {
  console.error(`\n  failed to run ${binPath}: ${result.error.message}\n`);
  process.exit(1);
}
process.exit(result.status === null ? 1 : result.status);
